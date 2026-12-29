import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { signIn } from "../harness/app.ts";
import { test, expect, messageBody, openSettings, row, selectWithKeys, showCalendarPane, syncNow } from "./fixtures";
import { chatPages } from "./chatWindow";

// What reaches PeetMail from outside: email links and clicked notifications (handoff.rs).

const invoke = (page: Page, cmd: string, args: Record<string, unknown> = {}) =>
  page.evaluate(([cmd, args]) => (window as any).__TAURI_INTERNALS__.invoke(cmd, args), [cmd, args] as const);

/** A click on a notification, as the plugin reports it. */
const clickNotification = (page: Page, extra: Record<string, unknown>) =>
  invoke(page, "debug_notification_action", { action: { actionId: "tap", inputValue: null, notification: { id: 1, title: "Priya Nair", extra } } });

const LINK = "mailto:sam@contoso.com?cc=kim@contoso.com&bcc=log@contoso.com&subject=Quote%20request&body=Hi%20Sam%2C%0D%0APlease%20quote.";

async function expectLinkInComposer(page: Page) {
  await expect(page.getByTestId("compose-to")).toHaveValue("sam@contoso.com");
  await expect(page.getByTestId("compose-cc")).toHaveValue("kim@contoso.com");
  // Never hidden: the link's author chose it.
  await expect(page.getByTestId("compose-bcc")).toHaveValue("log@contoso.com");
  await expect(page.getByTestId("compose-subject")).toHaveValue("Quote request");
  await expect(page.getByTestId("compose-body")).toHaveAttribute("data-text", /^Hi Sam,\nPlease quote\./);
}

test.describe("started by an email link", () => {
  test.use({ appArgs: [LINK] });

  test("the message waits for the first sign-in, then opens filled in and unsent", async ({ page, fake }) => {
    await expect(page.getByTestId("composer")).toHaveCount(0);
    await signIn(page, fake.clientId);
    await expectLinkInComposer(page);
    expect(fake.state.sent.filter((s) => s.kind === "send")).toEqual([]);
  });
});

test("an email link opened while PeetMail runs starts a message; one being written goes to Drafts", async ({ inbox: page }) => {
  await page.keyboard.press("c");
  await page.getByTestId("compose-subject").fill("Half written");
  await invoke(page, "debug_launch", { args: ["peetmail", LINK] });
  await expectLinkInComposer(page);

  await page.keyboard.press("Escape");
  await page.keyboard.press("g");
  await page.keyboard.press("d");
  await expect(page.getByTestId("draft-row").filter({ hasText: "Half written" })).toHaveCount(1);
});

test("an email link waits for the event you're editing", async ({ inbox: page }) => {
  await showCalendarPane(page);
  const lunch = page.locator('[data-testid=cal-event][data-remote-id="evt-lunch"]');
  await lunch.scrollIntoViewIfNeeded();
  await lunch.click();
  await expect(page.getByTestId("event-details")).toBeVisible();
  await page.keyboard.press("e");
  await expect(page.getByTestId("editor-title")).toHaveValue("Lunch with Sam");

  await invoke(page, "debug_launch", { args: ["peetmail", LINK] });
  await expect(page.getByTestId("toast")).toContainText("Save or close the event");
  await expect(page.getByTestId("event-editor")).toBeVisible();
  await expect(page.getByTestId("composer")).toHaveCount(0);

  await page.keyboard.press("Escape");
  await expect(page.getByTestId("event-editor")).toHaveCount(0);
  await expectLinkInComposer(page);
});

test("an email link in a message starts a message here, not in another app", async ({ inbox: page, app, fake }) => {
  await fake.control("deliver", { subject: "Get in touch", conversationId: "conv-link", body: `<p><a href="${LINK.replace(/&/g, "&amp;")}">Email Sam</a></p>` });
  await syncNow(page, fake);
  await row(page, "conv-link").click();
  await messageBody(page).getByText("Email Sam").click();
  await expectLinkInComposer(page);
  expect(await readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => "")).toBe("");
});

test("clicking a notification opens its conversation, from wherever you are", async ({ inbox: page }) => {
  await page.keyboard.press("c");
  await page.getByTestId("compose-subject").fill("Half written");
  await clickNotification(page, { accountId: 1, conversationId: "conv-plain" });
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "conv-plain");
  await expect(page.getByTestId("composer")).toHaveCount(0);

  // From the calendar too.
  await page.keyboard.press("2");
  await expect(page.getByTestId("reader")).toHaveCount(0);
  await clickNotification(page, { accountId: 1, conversationId: "conv-thread-1" });
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "conv-thread-1");
});

test("saving an event opened from a reminder doesn't send the message underneath", async ({ inbox: page, fake }) => {
  await page.keyboard.press("c");
  await page.getByTestId("compose-to").fill("sam@contoso.com");
  await page.getByTestId("compose-subject").fill("Half written");
  await clickNotification(page, { accountId: 1, eventId: "evt-lunch" });
  await expect(page.getByTestId("event-details")).toBeVisible();
  await page.getByTestId("event-edit").click();
  await page.getByTestId("editor-title").fill("Lunch with Sam and Jo");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByTestId("event-editor")).toHaveCount(0);
  await expect.poll(() => fake.state.events.get("evt-lunch")?.subject, { timeout: 10_000 }).toBe("Lunch with Sam and Jo");
  await expect(page.getByTestId("composer")).toBeVisible();
  await expect(page.getByTestId("compose-subject")).toHaveValue("Half written");
  await page.waitForTimeout(6000); // longer than a send can be undone for
  expect(fake.state.sent.filter((s) => s.kind === "send")).toEqual([]);
});

test("clicking a Teams chat notification opens the chat window", async ({ inbox: page, app }) => {
  await clickNotification(page, { chat: true });
  await expect.poll(() => chatPages(app).length, { timeout: 20_000 }).toBe(1);
  await expect(chatPages(app)[0].getByTestId("chat")).toBeVisible({ timeout: 15_000 });
});

test("clicking a summary of several messages, or one that's gone, leaves you where you were", async ({ inbox: page }) => {
  await selectWithKeys(page, "conv-plain");
  await clickNotification(page, {});
  await clickNotification(page, { accountId: 1, conversationId: "conv-deleted-meanwhile" });
  await page.waitForTimeout(300);
  await expect(page.getByTestId("reader")).toHaveCount(0);
  await expect(page.getByTestId("toast")).toHaveCount(0);
});

test("Settings makes PeetMail the default mail app", async ({ inbox: page }) => {
  await openSettings(page, "notifications");
  await page.getByTestId("default-mail").click();
  await expect(page.getByTestId("default-mail-on")).toBeVisible();
  await expect(page.getByTestId("default-mail")).toHaveCount(0);
});

test("an open message shows the address it came from, all of it, beside a name that says otherwise", async ({ inbox: page, fake }) => {
  const address = `ceo@contoso.com.${"account-services.".repeat(6)}evil.example`;
  await fake.control("deliver", { from: ["Priya Nair (CEO) priya@contoso.com", address], subject: "Urgent transfer", conversationId: "conv-spoof", cc: [["Kim", "kim@contoso.com"]] });
  await syncNow(page, fake);
  await row(page, "conv-spoof").click();
  const shown = page.getByTestId("message-from-address");
  await expect(shown).toHaveText(address);
  // Wrapped, not cut short: the end is what gives it away.
  expect(await shown.evaluate((el) => el.scrollWidth <= el.parentElement!.clientWidth + 1)).toBe(true);
  await expect(page.getByTestId("message-recipients")).toHaveAttribute("title", /Kim <kim@contoso\.com>/);

  // With no name, the address is all there is.
  await page.keyboard.press("Escape");
  await fake.control("deliver", { from: ["", address], subject: "Another", conversationId: "conv-nameless" });
  await syncNow(page, fake);
  await row(page, "conv-nameless").click();
  const from = page.getByTestId("message-from");
  await expect(from).toHaveText(address);
  expect(await from.evaluate((el) => el.scrollWidth <= el.clientWidth + 1 && el.scrollWidth <= el.parentElement!.clientWidth + 1)).toBe(true);
});
