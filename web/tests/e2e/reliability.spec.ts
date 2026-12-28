import { mkdirSync, readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";
import { selectView } from "./helpers";

const plans = fileURLToPath(new URL("../plans/", import.meta.url));
const command = "python3 -B -m unittest -v";

test("a rewritten check can be declined and staged without approving a substitute", async ({ page }, info) => {
  const daemon = await spawnDaemon({ plan: join(plans,"mismatch.json"), workspace:"git", methodLog:true });
  try {
    await page.goto(daemonUrl(daemon));
    await page.getByRole("button", {name:"Verification checks"}).click();
    const checks = page.getByRole("textbox", { name: "Verification checks" });
    await checks.fill(command);
    const input = page.getByRole("textbox",{name:"message",exact:true});
    await input.fill("Check the project");
    await input.press("Enter");
    const dialog = page.getByRole("dialog",{name:"approval required"});
    await expect(dialog).toContainText(command+" 2>&1");
    const notice = dialog.locator("[data-check-mismatch]");
    await expect(notice).toContainText(command);
    await expect(notice).toContainText(daemon.cwd);
    await notice.getByRole("button").click();
    await expect(checks).toHaveValue(command);
    const denied = page.locator('[data-tool-name="bash"][data-tool-state="skipped"]');
    await expect(denied).toHaveCount(1);
    await expect(denied.locator("[data-action-outcome]")).toHaveText("Declined");
    await expect(page.getByText("Request denied",{exact:true})).toHaveCount(0);
    await page.screenshot({path:info.outputPath("decision.png")});
    await expect(page.locator("[data-verification]").first()).toContainText("Verification incomplete");
    expect(readMethodLog(daemon).filter((m)=>m==="turn/submit")).toHaveLength(1);
    await page.getByRole("button",{name:"send message"}).click();
    await expect(dialog).toContainText(command);
    await expect(notice).toHaveCount(0);
    await dialog.getByRole("button",{name:/allow once/}).click();
    await expect(page.locator('[data-verification="passed"]').first()).toBeVisible();
    await page.goto("about:blank");
    await page.goto(daemonUrl(daemon));
    await expect(denied).toHaveCount(1);
    await expect(denied.locator("[data-action-outcome]")).toHaveText("Declined");
    await expect(page.getByText("Request denied",{exact:true})).toHaveCount(0);
    await expect(page.locator('[data-tool-name="bash"]')).toHaveCount(2);
  } finally { await daemon.stop(); }
});

test("compare the same test on both Git copies and leave the live checkout and verdict alone", async ({ page }, info) => {
  const daemon = await spawnDaemon({ plan:join(plans,"regression.json"),workspace:"git",methodLog:true });
  try {
    const guests = join(daemon.cwd,"guests.py");
    writeFileSync(guests, "def unique(items):\n    return items\n");
    writeFileSync(join(daemon.cwd, "test_guests.py"), "import unittest\nfrom guests import unique\n\nclass Guests(unittest.TestCase):\n    def test_empty(self):\n        self.assertEqual(unique([]), [])\n");
    writeFileSync(join(daemon.cwd, "README.md"), `Run \`${command}\` here.`);
    await page.goto(daemonUrl(daemon));
    await page.getByRole("button",{name:"Verification checks"}).click();
    await page.locator("[data-suggested-check]").click();
    await expect(page.getByRole("textbox",{name:"Verification checks"})).toHaveValue(command);
    expect(readMethodLog(daemon)).not.toContain("turn/submit");
    const input = page.getByRole("textbox",{name:"message",exact:true});
    await input.fill("Fix the guest list and add a regression test. This should also work at noon. Read test_guests.py.");
    await input.press("Enter");
    const approval = page.getByRole("dialog",{name:"approval required"});
    await expect(approval).toContainText(command);
    await expect(approval.locator("[data-check-match]")).toBeVisible();
    await approval.getByRole("button", {name:"Review edits"}).click();
    const live = page.locator("[data-live-review]");
    await expect(live).toContainText(command);
    await expect(live).toContainText("Matches selected check");
    await live.getByRole("combobox").selectOption("test_guests.py");
    await expect(live.locator("[data-live-edit]").first()).toBeInViewport();
    await expect(live).toContainText("test_duplicates");
    await page.keyboard.press("a");
    await page.keyboard.press("Escape");
    await expect(approval).toBeVisible();
    await expect(page.getByRole("timer", {name:"Turn elapsed time"})).toContainText("waiting for you");
    expect(readMethodLog(daemon)).not.toContain("approval/respond");
    await approval.getByRole("button",{name:/allow once/}).click();
    const card = page.locator('[aria-label="transcript"] [data-comparison]').first();
    await expect(card).toBeVisible();
    await card.locator("summary").first().click();
    // A later uncommitted edit must not affect either run.
    writeFileSync(guests, "raise RuntimeError('unrelated edit')\n");
    const testName = card.getByRole("textbox");
    await expect(testName).toHaveValue("test_duplicates");
    await expect(card.getByRole("button",{name:"Run both checks"})).toBeInViewport();
    expect(readMethodLog(daemon)).not.toContain("turn/compare");
    await card.getByRole("button",{name:"Run both checks"}).click();
    await expect(card).toContainText("Regression reproduced", { timeout: 12000 });
    await expect(card).toContainText("Before · Exit 1");
    await expect(card).toContainText("After · Exit 0");
    const view = page.getByRole("button", {name:"View diff"}).first();
    await view.click();
    const review = page.getByRole("dialog", {name:"Review changes"});
    const picker = review.getByRole("combobox",{name:"Changed file"});
    await expect(picker).toBeVisible();
    await review.getByRole("button",{name:"Test",exact:true}).click();
    await expect(picker.locator("option:checked")).toHaveText("test_guests.py");
    await review.getByRole("button",{name:"Original failure"}).click();
    await expect(review.locator("[data-review-target]")).toContainText("self.assertEqual");
    const line = review.getByRole("button",{name:"Add note · test_guests.py · new line 6"});
    await line.click();
    await review.getByRole("textbox").fill("Verify normalization here.");
    await review.getByRole("button",{name:"Save note"}).click();
    await review.getByRole("button",{name:"Implementation"}).click();
    await expect(picker.locator("option:checked")).toHaveText("guests.py");
    await page.keyboard.press("]");
    await page.screenshot({path:info.outputPath("review-note.png")});
    await expect(picker.locator("option:checked")).toHaveText("test_guests.py");
    await expect(review.locator("[data-verification]")).toBeInViewport();
    await page.keyboard.press("Escape");
    await view.click();
    await expect(review.getByText("Verify normalization here.")).toBeVisible();
    await page.keyboard.press("Escape");
    expect(readMethodLog(daemon).filter((m)=>m==="turn/diff")).toHaveLength(1);
    await testName.fill("test_empty");
    await card.getByRole("button",{name:"Run both checks"}).click();
    await expect(card).toContainText("Comparison inconclusive", { timeout: 12000 });
    await expect(page.locator('[data-verification="passed"]').first()).toBeVisible();
    expect(readFileSync(guests,"utf8")).toBe("raise RuntimeError('unrelated edit')\n");
    await page.goto("about:blank");
    await page.goto(daemonUrl(daemon));
    const search = page.getByRole("searchbox", {name: "search sessions"});
    await search.fill("noon");
    await expect(page.locator("[data-search-excerpt]").first()).toContainText("noon");
    await search.fill("test_guests.py");
    await expect(page.locator("[data-search-excerpt]").first()).toContainText("File · test_guests.py");
    expect(readMethodLog(daemon).filter((m)=>m==="turn/submit")).toHaveLength(1);
  } finally { await daemon.stop(); }
});

test("plain folders label edit excerpts and keep review separate from approval", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: join(plans,"regression.json"), workspace:"plain", methodLog:true });
  try {
    await page.setViewportSize({width: 1450, height: 930});
    await page.goto(daemonUrl(daemon));
    const input = page.getByRole("textbox",{name:"message",exact:true});
    await input.fill("Write tests in a plain folder");
    await input.press("Enter");
    const approval = page.getByRole("dialog",{name:"approval required"});
    await expect(approval).toContainText(command);
    await page.getByRole("button",{name:"bench",exact:true}).click();
    const files = page.locator("[data-live-changes]");
    const dialog = page.getByRole("dialog",{name:"Review live edits"});
    for (const [file, code] of [["guests.py", "dict.fromkeys"], ["test_guests.py", "test_duplicates"]] as const) {
      await files.getByRole("button",{name: file + " written",exact:true}).click();
      await expect(dialog).toContainText("Excerpt from last successful edit");
      await expect(dialog).toContainText(code);
      await expect(dialog).toContainText(command);
      await expect(dialog).not.toContainText("Matches selected check");
      await page.keyboard.press("Escape");
      await expect(approval).toBeVisible();
    }
    expect(readMethodLog(daemon)).not.toContain("approval/respond");
  } finally { await daemon.stop(); }
});

test("reopen a long history, page backward, search Trace and return to the latest reply", async ({ page }, info) => {
  const temp = mkdtempSync(join(tmpdir(),"history-plan-"));
  const plan = join(temp,"history.json");
  writeFileSync(plan, JSON.stringify({turns:Array.from({length:34},(_,i)=>({
    steps:[{blocks:["Reply "+i],stop_reason:"end_turn"}],when_exhausted:"panic",
  }))}));
  const daemon = await spawnDaemon({plan,workspace:"plain"});
  try {
    await page.goto(daemonUrl(daemon));
    const input = page.getByRole("textbox",{name:"message",exact:true});
    const latest = page.locator('[data-chat-kind="assistant"]').last();
    for(let i=0;i<34;i++){
      await input.fill("Prompt "+i);
      await input.press("Enter");
      await expect(latest).toHaveText("Reply "+i);
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-turn","idle");
    }
    // Hephaestus intentionally strips the secret after connecting.
    await page.goto("about:blank");
    await page.goto(daemonUrl(daemon));
    await expect(latest).toHaveText("Reply 33");
    await expect(page.locator('[data-chat-kind="assistant"]')).toHaveCount(16);
    const older = page.getByRole("button",{name:"Show earlier messages"});
    await older.click();
    await expect(page.locator('[data-chat-kind="assistant"]')).toHaveCount(32);
    await older.click();
    await expect(page.locator('[data-chat-kind="assistant"]')).toHaveCount(34);
    await expect(page.locator('[data-chat-kind="user"]').first()).toHaveText(/Prompt 0/);
    await selectView(page,"trace");
    await page.getByRole("searchbox",{name:"search trace steps"}).fill("Prompt 0");
    await expect(page.locator('[data-trace-row="input"]').first()).toContainText("Prompt 0");
    await page.getByRole("button",{name:"Context",exact:true}).click();
    const inspector = page.getByRole("dialog",{name:"Model input"});
    const requests = inspector.getByRole("combobox",{name:"Model request"});
    await expect(inspector.getByText("Input in model order")).toBeVisible();
    await expect(requests.locator("option")).toHaveCount(34);
    await requests.selectOption({index:0});
    await expect(inspector.getByText("Input in model order")).toBeVisible();
    const history = inspector.locator("summary").filter({hasText:"User message"});
    await expect(history).toHaveCount(1);
    await history.first().click();
    await expect(inspector).toContainText("Prompt 0");
    await expect(inspector).not.toContainText("Prompt 1");
    await page.screenshot({path:info.outputPath("context.png")});
    await inspector.getByRole("button",{name:"Done"}).click();
    await selectView(page,"transcript");
    await expect(page.locator('[data-chat-kind="assistant"]')).toHaveCount(34);
    await page.locator("[data-jump-latest]").click();
    await expect(latest).toBeInViewport();
  } finally {
    await daemon.stop();
    rmSync(temp,{recursive:true,force:true});
  }
});

test("context uses the recorded memory revision even after a disk edit", async ({ page }, info) => {
  const daemon = await spawnDaemon({echo:true,workspace:"git",methodLog:true});
  try {
    const memory = join(daemon.cwd, ".hephaestus", "MEMORY.md");
    mkdirSync(join(daemon.cwd, ".hephaestus"), {recursive:true});
    writeFileSync(memory, "Run the unit tests before review.\n");
    await page.goto(daemonUrl(daemon));
    const input = page.getByRole("textbox", { name:"message", exact:true });
    const sidebar = page.getByTestId("sidebar");
    const send = async (message:string) => {
      const replies = page.locator('[data-chat-kind="assistant"]');
      const before = await replies.count();
      await input.fill(message);
      await input.press("Enter");
      await expect(replies).toHaveCount(before + 1);
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-turn","idle");
    };
    const inspect = async () => {
      await selectView(page,"trace");
      await page.getByRole("button",{name:"Context",exact:true}).click();
      const dialog = page.getByRole("dialog",{name:"Model input"});
      await dialog.locator("summary").filter({hasText:"Project memory"}).click();
      await expect(dialog).toContainText(/excerpt SHA-256 [a-f0-9]{12}/);
      return dialog;
    };
    await send("Start the review");
    writeFileSync(memory, "Run the integration tests before review.\n");
    await send("Continue the review");
    const previous = await inspect();
    await expect(previous).toContainText("Run the unit tests before review.");
    await expect(previous).not.toContainText("Run the integration tests before review.");
    await page.screenshot({path:info.outputPath("memory.png")});
    await previous.getByRole("button",{name:"Done"}).click();
    await selectView(page,"transcript");
    await sidebar.getByRole("button",{name:"new session"}).click();
    await expect(sidebar.locator("li")).toHaveCount(2);
    await send("Begin another review");
    const current = await inspect();
    await expect(current).toContainText("Run the integration tests before review.");
    await expect(current).not.toContainText("Run the unit tests before review.");
    expect(readMethodLog(daemon).filter((m)=>m==="turn/submit")).toHaveLength(3);
  } finally { await daemon.stop(); }
});

test("a Rust integration test identifies its failing assertion in both snapshots", async ({ page }) => {
  const daemon = await spawnDaemon({plan: join(plans,"rust-regression.json"), workspace:"git"});
  try {
    mkdirSync(join(daemon.cwd,"src"));
    mkdirSync(join(daemon.cwd,"tests"));
    writeFileSync(join(daemon.cwd,".gitignore"),"target/\n");
    writeFileSync(join(daemon.cwd,"Cargo.toml"), '[package]\nname = "guest"\nversion = "0.1.0"\nedition = "2021"\n');
    writeFileSync(join(daemon.cwd,"Cargo.lock"),'# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n[[package]]\nname = "guest"\nversion = "0.1.0"\n');
    writeFileSync(join(daemon.cwd,"src/lib.rs"), "pub fn count() -> usize { 1 }\n");
    await page.goto(daemonUrl(daemon));
    await page.getByRole("button",{name:"Verification checks"}).click();
    await page.getByRole("textbox",{name:"Verification checks"}).fill("cargo test");
    const input=page.getByRole("textbox",{name:"message",exact:true});
    await input.fill("Fix the count");
    await input.press("Enter");
    // The default policy permits plain cargo test.
    const card = page.locator('[aria-label="transcript"] [data-comparison]').first();
    await expect(card).toBeVisible({timeout:12000});
    await card.locator("summary").first().click();
    await expect(card.getByRole("textbox")).toHaveValue("counts_guests");
    await card.getByRole("button",{name:"Run both checks"}).click();
    await expect(card).toContainText("Regression reproduced",{timeout:12000});
    await page.getByRole("button",{name:"View diff"}).first().click();
    const review = page.getByRole("dialog",{name:"Review changes"});
    await review.getByRole("button",{name:"Original failure"}).click();
    await expect(review.locator("[data-review-target]")).toContainText("assert_eq!(guest::count(), 2)");
  } finally { await daemon.stop(); }
});

test("a failed check links the actual assertion and cannot be promoted by a note", async ({page}, info) => {
  const dir = mkdtempSync(join(tmpdir(), "failed-check-"));
  const plan = join(dir,"plan.json");
  const testBody = "import unittest\n\nclass Sample(unittest.TestCase):\n    def test_total(self):\n        self.assertEqual(2+2, 5)\n";
  writeFileSync(plan,JSON.stringify({turns:[{steps:[
    {blocks:[],tool_calls:[{id:"write",name:"write",args:{path:"test_math.py",content:testBody}}],stop_reason:"tool_use"},
    {blocks:[],tool_calls:[{id:"check",name:"bash",args:{command}}],stop_reason:"tool_use"},
    {blocks:["Test failed."],stop_reason:"end_turn"},
  ],when_exhausted:"panic"}]}));
  const daemon = await spawnDaemon({plan,workspace:"git",methodLog:true});
  try {
    await page.goto(daemonUrl(daemon));
    await page.getByRole("button",{name:"Verification checks"}).click();
    await page.getByRole("textbox",{name:"Verification checks"}).fill(command);
    const input = page.getByRole("textbox",{name:"message",exact:true});
    await input.fill("Check the total");
    await input.press("Enter");
    await page.getByRole("dialog",{name:"approval required"}).getByRole("button",{name:/allow once/}).click();
    await expect(page.getByText("Blocked by failed checks").first()).toBeVisible();
    await page.getByRole("button",{name:"View diff"}).first().click();
    const review = page.getByRole("dialog",{name:"Review changes"});
    await review.getByRole("button",{name:"Failing line"}).click();
    await expect(review.locator("[data-review-target]")).toContainText("self.assertEqual(2+2, 5)");
    await review.getByRole("button",{name:/Add note .*new line 5/}).click();
    await review.getByRole("textbox").fill("Expected total should be four.");
    await review.getByRole("button",{name:"Save note"}).click();
    await expect(review.getByText("Blocked by failed checks")).toBeVisible();
    await page.screenshot({path:info.outputPath("failed-line.png")});
    expect(readMethodLog(daemon).filter((m)=>m==="turn/submit")).toHaveLength(1);
  } finally {
    await daemon.stop();
    rmSync(dir,{recursive:true,force:true});
  }
});
