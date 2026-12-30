import { test, expect, row, snap } from "./fixtures";
import type { Page } from "@playwright/test";

const message = (page: Page, id: number) => page.getByTestId("message").nth(id);
const focused = (page: Page) => page.locator("[data-testid=message][data-focused=true]");
const replies = (fake: { state: { sent: Record<string, any>[] } }) => fake.state.sent.filter((s) => s.kind === "reply");

// conv-thread-1: four messages, the last of them unread, then your reply. The unread one and
// your reply open; the rest are folded.
test(", and . step through the messages, and r answers the one you're on", async ({ inbox: page, fake }, testInfo) => {
  await row(page, "conv-thread-1").click();
  await expect(page.locator("[data-testid=message][data-expanded=true]")).toHaveCount(2);
  await expect(focused(page)).toHaveCount(0);

  await page.keyboard.press(",");
  await expect(message(page, 2)).toHaveAttribute("data-focused", "true");
  await expect(message(page, 2)).toHaveAttribute("data-expanded", "true");
  await page.keyboard.press(",");
  await expect(message(page, 1)).toHaveAttribute("data-focused", "true");
  await expect(message(page, 1).getByTestId("message-header")).toBeInViewport();
  await expect(focused(page)).toHaveCount(1);
  await snap(page, testInfo, "message-focused");
  await page.keyboard.press(".");
  await expect(message(page, 2)).toHaveAttribute("data-focused", "true");
  await page.keyboard.press(",");

  await page.keyboard.press("r");
  await expect(page.getByTestId("composer")).toHaveAttribute("data-inline", "true");
  await expect(page.getByTestId("compose-to")).toHaveValue("sam.carter@contoso.com");
  await page.keyboard.type("Yes to that.");
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => replies(fake).length, { timeout: 10_000 }).toBe(1);
  expect(replies(fake)[0].messageId).toBe("msg-thread-1");
  // Answered: r is about the newest again.
  await expect(focused(page)).toHaveCount(0);
});

test("without stepping, r still answers the newest message", async ({ inbox: page, fake }) => {
  await row(page, "conv-thread-1").click();
  await expect(page.getByTestId("message")).toHaveCount(5);
  await page.keyboard.press("r");
  await page.keyboard.type("Sounds good.");
  await page.keyboard.press("Control+Enter");
  await expect.poll(() => replies(fake).length, { timeout: 10_000 }).toBe(1);
  expect(replies(fake)[0].messageId).toBe("msg-thread-3");
});

test("o opens and folds the message you're on, O all of them, and a click picks the one to answer", async ({ inbox: page }) => {
  await row(page, "conv-thread-1").click();
  const open = page.locator("[data-testid=message][data-expanded=true]");
  await expect(open).toHaveCount(2);
  await page.keyboard.press("o"); // the first open one
  await expect(message(page, 3)).toHaveAttribute("data-expanded", "false");
  await page.keyboard.press("o");
  await expect(message(page, 3)).toHaveAttribute("data-expanded", "true");
  await page.keyboard.press("Shift+O");
  await expect(open).toHaveCount(5);
  await page.keyboard.press("Shift+O");
  await expect(open).toHaveCount(2); // the one you're on, and the newest

  await message(page, 0).getByTestId("message-header").click();
  await expect(message(page, 0)).toHaveAttribute("data-focused", "true");
  await page.keyboard.press("r");
  await expect(page.getByTestId("compose-to")).toHaveValue("jordan.lee@contoso.com");
  // Looking something up while you write doesn't change who it goes to.
  await message(page, 1).getByTestId("message-header").click();
  await expect(message(page, 1)).toHaveAttribute("data-expanded", "true");
  await expect(message(page, 0)).toHaveAttribute("data-focused", "true");
});
