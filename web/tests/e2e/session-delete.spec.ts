// gui.md §8 item 8's UI half (landed 2026-09-19): the sidebar's own delete affordance, against a
// REAL `scripted_daemon` subprocess -- `session/delete` is real on the Rust side (the ruling
// this whole item ports: it appends `JournalEvent::SessionHidden`, and `session/list` excludes a
// hidden session by default). Mirrors `sessions.spec.ts`'s own shape (the default `echo.json`
// plan's `daemon` fixture, no scripted plan needed) and its own two-step "row's first button is
// switch, second is close" DOM-order convention, extended by delete's own third button.
//
// WRITTEN BUT NOT RUN, per this task's own instructions -- the harness needs a built
// `scripted_daemon` example (`cargo build --example scripted_daemon -p hephaestus-gateway`) and
// `npm --prefix web run build`, neither of which this batch's gate runs.
import { daemonUrl, expect, test } from "../harness";

test.describe("flow: the sidebar's delete affordance (gui.md §8 item 8's UI half)", () => {
  test("creating two sessions, deleting the inactive one removes it from the sidebar and leaves the other active", async ({
    page,
    daemon,
  }) => {
    await page.goto(daemonUrl(daemon));
    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "connected");

    const sidebar = page.getByTestId("sidebar");
    await expect(sidebar).toBeVisible();

    // Exactly one row at cold load -- the session the entry sequence created (spec §6.1's
    // "--continue" default falling back to create), the same starting point `sessions.spec.ts`
    // begins from.
    await expect(sidebar.locator("li")).toHaveCount(1);

    // + New session: two rows now, the fresh one active.
    await sidebar.getByRole("button", { name: "new session" }).click();
    await expect(sidebar.locator("li")).toHaveCount(2);
    const activeRow = sidebar.locator('li[data-session-active="true"]');
    await expect(activeRow).toHaveCount(1);
    const inactiveRow = sidebar.locator('li[data-session-active="false"]');
    await expect(inactiveRow).toHaveCount(1);
    const activeRowId = await activeRow.getAttribute("data-session-row");

    // The delete affordance is reachable on the INACTIVE row -- hovering is not something
    // Playwright needs to simulate for a `focus-visible`/`group-hover` control: the button
    // exists in the DOM regardless of `opacity-0`, and `getByRole` finds it by its accessible
    // name whether or not it is currently painted visible to a pointer.
    const deleteButton = inactiveRow.getByRole("button", { name: /^delete session/ });
    await deleteButton.click();

    // Two-step inline confirm -- NOT the browser's own `confirm()`: clicking "delete" once must
    // not have deleted anything yet.
    await expect(sidebar.locator("li")).toHaveCount(2);
    const confirmButton = inactiveRow.getByRole("button", { name: /^confirm delete session/ });
    const cancelButton = inactiveRow.getByRole("button", { name: /^cancel delete session/ });
    await expect(confirmButton).toBeVisible();
    await expect(cancelButton).toBeVisible();

    // Cancel backs out with nothing sent and nothing removed.
    await cancelButton.click();
    await expect(sidebar.locator("li")).toHaveCount(2);
    await expect(inactiveRow.getByRole("button", { name: /^delete session/ })).toBeVisible();

    // The real flow: delete, confirm.
    await inactiveRow.getByRole("button", { name: /^delete session/ }).click();
    await inactiveRow.getByRole("button", { name: /^confirm delete session/ }).click();

    // The row leaves the sidebar -- optimistically, off session/delete's own reply, no manual
    // refresh needed.
    await expect(sidebar.locator("li")).toHaveCount(1);

    // The other session -- the one this tab was actually looking at -- stays exactly as it was:
    // still the active row, same session id, composer untouched, nothing navigated.
    const remainingRow = sidebar.locator("li");
    await expect(remainingRow).toHaveAttribute("data-session-active", "true");
    await expect(remainingRow).toHaveAttribute("data-session-row", activeRowId ?? "");
    await expect(page.locator('[data-conn][data-session-status]')).toHaveAttribute("data-session-status", "ready");

    // Deleting is reachable for a CLOSED row too (gui.md §7.4: hiding a closed session is the
    // common case) -- create a third session, close the now-inactive second one, then delete
    // its closed row.
    await sidebar.getByRole("button", { name: "new session" }).click();
    await expect(sidebar.locator("li")).toHaveCount(2);
    const toClose = sidebar.locator('li[data-session-active="false"]');
    await toClose.getByRole("button", { name: /^close session/ }).click();
    await expect(sidebar.locator("li:has-text('(closed)')")).toHaveCount(1);
    const closedRow = sidebar.locator("li:has-text('(closed)')");
    await closedRow.getByRole("button", { name: /^delete session/ }).click();
    await closedRow.getByRole("button", { name: /^confirm delete session/ }).click();
    await expect(sidebar.locator("li")).toHaveCount(1);
    await expect(sidebar.locator("li:has-text('(closed)')")).toHaveCount(0);
  });

  test("the footer's 'show hidden' toggle re-lists hidden sessions, dimmed, with a hidden tag", async ({ page, daemon }) => {
    await page.goto(daemonUrl(daemon));
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");

    const sidebar = page.getByTestId("sidebar");
    await sidebar.getByRole("button", { name: "new session" }).click();
    await expect(sidebar.locator("li")).toHaveCount(2);

    const inactiveRow = sidebar.locator('li[data-session-active="false"]');
    const deletedId = await inactiveRow.getAttribute("data-session-row");
    await inactiveRow.getByRole("button", { name: /^delete session/ }).click();
    await inactiveRow.getByRole("button", { name: /^confirm delete session/ }).click();
    await expect(sidebar.locator("li")).toHaveCount(1);

    const toggle = page.locator("[data-sidebar-show-hidden]");
    await expect(toggle).toHaveAttribute("data-sidebar-show-hidden", "false");
    await toggle.click();
    await expect(toggle).toHaveAttribute("data-sidebar-show-hidden", "true");

    // The hidden row comes back, dimmed, tagged -- and it is the SAME session that was deleted.
    await expect(sidebar.locator("li")).toHaveCount(2);
    const hiddenRow = sidebar.locator(`li[data-session-row="${deletedId}"]`);
    await expect(hiddenRow).toBeVisible();
    await expect(hiddenRow.locator("[data-session-hidden-tag]")).toBeVisible();

    // Toggling back off hides it again, without a page reload.
    await toggle.click();
    await expect(sidebar.locator("li")).toHaveCount(1);
  });
});
