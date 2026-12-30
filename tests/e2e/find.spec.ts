import { test, expect, messageBody, row, snap, syncNow } from "./fixtures";
import type { Page } from "@playwright/test";

/** The match you're at, wherever its message is. */
const current = (page: Page, nth: number) => messageBody(page, nth).locator("mark[data-current]");

/** Two messages, the older one read (so it opens folded). */
async function deliverPlan(fake: { control: (route: string, body?: any) => Promise<any> }) {
  const lines = Array.from({ length: 60 }, (_, i) => `<p>Line ${i}</p>`).join("");
  const { ids } = await fake.control("deliver", {
    subject: "Venue", conversationId: "conv-find", receivedAt: new Date(Date.now() - 3_600_000).toISOString(), body: `<p>The <b>town hall</b> is free.</p>${lines}<p>Ask about the Town Hall kitchen.</p>`,
  });
  await fake.control("update", { id: ids[0], fields: { isRead: true } });
  await fake.control("deliver", { subject: "RE: Venue", conversationId: "conv-find", body: "<p>Town hall it is, then.</p>" });
}

test("Ctrl+F finds in every message of the conversation, Enter goes on and Shift+Enter back, Esc closes", async ({ inbox: page, fake }, testInfo) => {
  await deliverPlan(fake);
  await syncNow(page, fake);
  await row(page, "conv-find").click();
  const messages = page.getByTestId("message");
  await expect(messages.first()).toHaveAttribute("data-expanded", "false");
  await expect(messageBody(page).getByText("Town hall it is")).toBeVisible();

  await page.keyboard.press("Control+f");
  await expect(page.getByTestId("find-input")).toBeFocused();
  await page.keyboard.type("town hall");
  // Also in the message that was folded, and across the bold.
  await expect(messages.first()).toHaveAttribute("data-expanded", "true");
  await expect(page.getByTestId("find-count")).toHaveText("1 of 3");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("find-count")).toHaveText("2 of 3");
  await expect(current(page, 0)).toHaveText("Town Hall");
  await expect(current(page, 0)).toBeInViewport();
  await snap(page, testInfo, "find");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("find-count")).toHaveText("3 of 3");
  await expect(current(page, 1)).toBeInViewport();
  await expect(current(page, 0)).toHaveCount(0);
  await page.keyboard.press("Enter"); // round to the first
  await expect(page.getByTestId("find-count")).toHaveText("1 of 3");
  await page.keyboard.press("Shift+Enter");
  await expect(page.getByTestId("find-count")).toHaveText("3 of 3");

  // A message you fold isn't looked in.
  await messages.first().getByTestId("message-header").click();
  await expect(page.getByTestId("find-count")).toHaveText("1 of 1");
  await messages.first().getByTestId("message-header").click();
  await expect(page.getByTestId("find-count")).toHaveText(/ of 3$/);

  await page.getByTestId("find-input").click();
  await page.keyboard.press("Control+a");
  await page.keyboard.type("nowhere");
  await expect(page.getByTestId("find-count")).toHaveText("No matches");

  await page.keyboard.press("Escape");
  await expect(page.getByTestId("find-bar")).toHaveCount(0);
  await expect(page.getByTestId("reader"), "Esc closed only the box").toBeVisible();
  await expect(messages.first()).toHaveAttribute("data-expanded", "false");
  await expect(messageBody(page).locator("mark")).toHaveCount(0);
});

test("F3 goes on after clicking into the message, and the box goes with the conversation", async ({ inbox: page, fake }) => {
  await deliverPlan(fake);
  await syncNow(page, fake);
  await row(page, "conv-find").click();
  await expect(page.getByTestId("reader")).toBeVisible();
  await page.keyboard.press("Control+f");
  await page.keyboard.type("town hall");
  await expect(page.getByTestId("find-count")).toHaveText("1 of 3");
  await page.getByTestId("message-body").first().click({ position: { x: 300, y: 20 } });
  await page.keyboard.press("F3");
  await expect(page.getByTestId("find-count")).toHaveText("2 of 3");
  await page.keyboard.press("Shift+F3");
  await expect(page.getByTestId("find-count")).toHaveText("1 of 3");
  await page.keyboard.press("j");
  await expect(page.getByTestId("reader").locator("h1")).not.toHaveText("Venue");
  await expect(page.getByTestId("find-bar")).toHaveCount(0);
});

test("Ctrl+F in the list searches your mail; with the reading pane it finds in the message", async ({ inbox: page }) => {
  await page.keyboard.press("Control+f");
  await expect(page.getByTestId("search-input")).toBeFocused();
  await page.keyboard.press("Escape");
  await page.keyboard.press("v");
  await expect(messageBody(page).getByText("Had a look at the numbers")).toBeVisible();
  await page.keyboard.press("Control+f");
  await page.keyboard.type("numbers");
  await expect(page.getByTestId("find-count")).toHaveText(/^1 of \d+$/);
});

test("a message that can't be loaded doesn't keep it searching", async ({ inbox: page, fake }) => {
  await fake.control("deliver", { subject: "Unlucky", conversationId: "conv-unlucky" });
  await fake.control("config", { failBody: true });
  await syncNow(page, fake);
  await row(page, "conv-unlucky").click();
  await expect(page.getByTestId("message-body-error")).toBeVisible();
  await page.keyboard.press("Control+f");
  await page.keyboard.type("anything");
  await expect(page.getByTestId("find-count")).toHaveText("No matches");
});
