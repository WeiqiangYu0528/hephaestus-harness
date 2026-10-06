// The ask_user spec's Playwright flows (the T3b brief, 2026-10-06): the model stops mid-turn to put
// a multiple-choice question to the person, the question card takes the composer's place, and the
// answer goes back as the tool's result. Driven end to end against a real daemon whose scripted
// model (`plans/ask-user.json`) calls `ask_user` once, with one question and three options -- no
// new daemon flag: the scenario is an ordinary plan over the real tool catalog.
//
// Held still the way `approvals.spec.ts` is (Constraint 23 mechanism 1): the tool call BLOCKS the
// turn on the person's answer, so between `question/request` and the click nothing can arrive,
// and every assertion is Playwright's own auto-retrying `expect` against a real state transition,
// never a sleep. The card's single digit keys need no arming wait (`ui/QuestionTakeover.tsx`: a
// stray digit only ticks a box), unlike the approval takeover's a / A / d.
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";
import { submit } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const ASK_USER_PLAN = join(HERE, "..", "plans", "ask-user.json");

/** Captures every outgoing WebSocket frame of `page` into the returned array. Registered before the
 * page loads, because the socket opens during `goto`. */
function captureSentFrames(page: Page): string[] {
  const sent: string[] = [];
  page.on("websocket", (ws) => {
    ws.on("framesent", (frame) => {
      if (typeof frame.payload === "string") {
        sent.push(frame.payload);
      }
    });
  });
  return sent;
}

/** The `answers` of every `question/respond` this page has SENT, in order: an array for an
 * answer, `null` for a dismissal. */
function answersSent(frames: readonly string[]): unknown[] {
  const answers: unknown[] = [];
  for (const frame of frames) {
    if (frame.includes('"question/respond"')) {
      const message = JSON.parse(frame) as { readonly params?: { readonly answers?: unknown } };
      answers.push(message.params?.answers);
    }
  }
  return answers;
}

test.describe("flow 1: answering -- pick the second option, Send, and the answer is the tool's result", () => {
  test("the card takes the composer's place and raises the signals; Send answers, the card goes, the turn completes", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: ASK_USER_PLAN });
    try {
      const sent = captureSentFrames(page);
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "pick a database for me");

      // The card replaces the composer -- not merely disables it -- and the "needs you" signals
      // are up: the root's `data-approval` (the Mac app's dock badge reads it) and the session
      // status the header chip and the sidebar card are drawn from.
      const card = page.getByTestId("question-card");
      await expect(card).toBeVisible();
      await expect(page.getByRole("textbox", { name: "message" })).toHaveCount(0);
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(root).toHaveAttribute("data-session-status", "approval");
      await expect(root).toHaveAttribute("data-turn", "running");

      // What the model asked: the header chip, the question, three radios, a description in the
      // muted style, and the Other field for question 1.
      await expect(card.locator('[data-question-role="header"]')).toHaveText("Database");
      await expect(card).toContainText("Which database should the project use?");
      await expect(card.getByRole("radio")).toHaveCount(3);
      await expect(card).toContainText("One file, no server to run.");
      await expect(card.getByLabel("other answer for question 1")).toBeVisible();

      // Send waits for an answer.
      const send = card.getByRole("button", { name: "Send", exact: true });
      await expect(send).toBeDisabled();

      // A stray Escape must not throw the model's question away.
      await page.keyboard.press("Escape");
      await expect(card).toBeVisible();

      // The second option, then Send.
      await card.getByRole("radio", { name: "Postgres" }).check();
      await expect(send).toBeEnabled();
      await send.click();

      // The card goes, the signals drop, the composer is back.
      await expect(card).toHaveCount(0);
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(page.getByRole("textbox", { name: "message" })).toBeVisible();

      // The turn completes, and the tool's result is the chosen label.
      const tool = page.locator('[data-tool-name="ask_user"]');
      await expect(tool).toHaveAttribute("data-tool-state", "ok");
      await expect(tool).toContainText("A1: Postgres");
      await expect(page.locator('[data-chat-kind="assistant"]').last()).toContainText("carrying on");
      await expect(root).toHaveAttribute("data-turn", "idle");

      // On the wire: one answer for the one question, the chosen label and no text.
      expect(answersSent(sent)).toEqual([[{ selected: ["Postgres"], text: null }]]);
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("flow 2: Skip -- the model is told the person dismissed the question", () => {
  test("Skip sends `answers: null`, the card goes, and the tool's result says it was dismissed", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: ASK_USER_PLAN });
    try {
      const sent = captureSentFrames(page);
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "pick a database for me");
      const card = page.getByTestId("question-card");
      await expect(card).toBeVisible();

      await card.getByRole("button", { name: "Skip", exact: true }).click();

      await expect(card).toHaveCount(0);
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(page.getByRole("textbox", { name: "message" })).toBeVisible();

      const tool = page.locator('[data-tool-name="ask_user"]');
      await expect(tool).toHaveAttribute("data-tool-state", "ok");
      await expect(tool).toContainText("dismissed");
      await expect(root).toHaveAttribute("data-turn", "idle");
      expect(answersSent(sent)).toEqual([null]);
    } finally {
      await daemon.stop();
    }
  });
});

// WHY A SECOND TAB. A reload closes the old socket before the new page has opened its own, so for a
// moment no client is attached -- and what a daemon does with a question nobody can hear is the
// daemon's own rule (`Server::nobody_can_hear`), not this client's. Today a gateway daemon never
// applies it (`Listener::run` attaches every connection's writer as `local_writer`, which that
// predicate reads as "someone is listening"), so a lone tab WOULD get its card back -- measured by
// hand -- but a spec must not rest on that. A second tab keeps a listener attached across the
// reload, and it is also the very situation the re-send rule exists for: a client that subscribes
// while a question is pending is told about it again.
test.describe("flow 3: a reload while the question is pending brings the card back", () => {
  test("the reloaded tab gets the pending question again, and answering it clears the other tab's card too", async ({ page, context }) => {
    const daemon = await spawnDaemon({ plan: ASK_USER_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "pick a database for me");
      const card = page.getByTestId("question-card");
      await expect(card).toBeVisible();

      // A second client, attached while the question is pending: told about it on subscribing.
      const other = await context.newPage();
      await other.goto(daemonUrl(daemon));
      const otherCard = other.getByTestId("question-card");
      await expect(otherCard).toBeVisible();
      await expect(otherCard).toContainText("Which database should the project use?");

      // A genuine fresh load of the first tab. `page.reload()` could never work (`readSecret()`
      // strips the `#k=` fragment, so the reloaded URL carries no secret), and a bare `goto` of
      // the same URL differs only in its fragment -- a same-document navigation that re-runs
      // nothing (`reconnect.spec.ts` flow 8b): a hop through `about:blank` forces a real load.
      await page.goto("about:blank");
      await page.goto(daemonUrl(daemon));
      await expect(root).toHaveAttribute("data-conn", "connected");

      // The card is back, with the question and its signals, and the composer is not.
      await expect(card).toBeVisible();
      await expect(card).toContainText("Which database should the project use?");
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(page.getByRole("textbox", { name: "message" })).toHaveCount(0);

      // Answer from the reloaded tab, by the digit key this time: `1` picks the first option of
      // the first unanswered question, with focus nowhere in particular.
      await page.keyboard.press("1");
      await expect(card.getByRole("radio", { name: "SQLite" })).toBeChecked();
      await card.getByRole("button", { name: "Send", exact: true }).click();

      // The answer clears BOTH tabs: `question/resolved` goes to everyone who was told. The other
      // tab never answered, so it says why its card went; both get their composers back.
      await expect(card).toHaveCount(0);
      await expect(otherCard).toHaveCount(0);
      await expect(page.getByRole("textbox", { name: "message" })).toBeVisible();
      await expect(other.getByRole("textbox", { name: "message" })).toBeVisible();
      await expect(other.locator('[data-chat-kind="notice"]', { hasText: "this question was closed" })).toHaveCount(1);

      // The turn finished on the answer the reloaded tab gave.
      await expect(page.locator('[data-tool-name="ask_user"]')).toContainText("A1: SQLite");
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("flow 4: a typed answer -- Other, Enter, and the composer is back", () => {
  test("typing in Other selects it, Enter in the field sends the trimmed text, and the composer returns", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: ASK_USER_PLAN });
    try {
      const sent = captureSentFrames(page);
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "pick a database for me");
      const card = page.getByTestId("question-card");
      await expect(card).toBeVisible();
      const send = card.getByRole("button", { name: "Send", exact: true });
      await expect(send).toBeDisabled();

      // Typing in Other is an answer: Send comes alive, and an option picked first is let go --
      // a single choice cannot be an option AND something else.
      await card.getByRole("radio", { name: "SQLite" }).check();
      const other = card.getByLabel("other answer for question 1");
      await other.fill("  something custom  ");
      await expect(card.getByRole("radio", { name: "SQLite" })).not.toBeChecked();
      await expect(send).toBeEnabled();

      // Clearing it again takes the answer away.
      await other.fill("");
      await expect(send).toBeDisabled();
      await other.fill("  something custom  ");
      await expect(send).toBeEnabled();

      // Enter in the text field submits, and the text goes out trimmed.
      await other.press("Enter");
      await expect(card).toHaveCount(0);
      await expect(page.getByRole("textbox", { name: "message" })).toBeVisible();
      await expect(root).toHaveAttribute("data-approval", "none");

      const tool = page.locator('[data-tool-name="ask_user"]');
      await expect(tool).toHaveAttribute("data-tool-state", "ok");
      await expect(tool).toContainText("A1: something custom");
      await expect(root).toHaveAttribute("data-turn", "idle");
      expect(answersSent(sent)).toEqual([[{ selected: [], text: "something custom" }]]);
    } finally {
      await daemon.stop();
    }
  });
});
