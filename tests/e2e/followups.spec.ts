import { closed, test, expect, row, selectWithKeys, selectedRow, showRecentPane, snap, syncNow, toasts, waitForSyncIdle, openSettings, showSettingsPage } from "./fixtures";
import type { Page } from "@playwright/test";
import { GMAIL_ACCOUNT, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET } from "../harness/fake-gmail.ts";

type Fake = Parameters<Parameters<typeof test>[2]>[0]["fake"];

/** Sets a reminder through the backend, for a time a test can wait for, and waits until it's past. */
async function remindSoon(page: Page, conversationId: string) {
  const until = Date.now() + 1500;
  await page.evaluate(
    ({ conversationId, until }) => (window as any).__TAURI_INTERNALS__.invoke("remind_threads", { targets: [{ accountId: 1, conversationId }], until }),
    { conversationId, until: new Date(until).toISOString() },
  );
  await page.waitForTimeout(until + 200 - Date.now());
}

async function go(page: Page, key: string, mailbox: string) {
  await page.keyboard.press("g");
  await page.keyboard.press(key);
  await expect(page.getByTestId("mailbox-title")).toHaveAttribute("data-mailbox", mailbox);
}

async function goInbox(page: Page) {
  await page.keyboard.press("g");
  await page.keyboard.press("i");
  await expect(page.getByTestId("mailbox-title")).toHaveCount(0);
}

/** A question of mine in Sent that nobody has answered. */
async function ask(page: Page, fake: Fake) {
  await fake.control("deliver", { subject: "Quote for the roof", conversationId: "conv-ask", folder: "sentitems", from: ["Boris Dragon", "boris@peetmail.test"], to: [["Priya Nair", "priya@fabrikam.io"]], receivedAt: new Date(Date.now() - 86_400_000).toISOString() });
  await syncNow(page, fake);
}

const preset = (page: Page, id: string) => page.getByTestId("snooze-preset").and(page.locator(`[data-id=${id}]`));

test("a message sent with a reminder waits in Snoozed, and comes back when nobody has replied", async ({ inbox: page, fake, app }, testInfo) => {
  await page.keyboard.press("c");
  await page.getByTestId("compose-to").fill("priya@fabrikam.io");
  await page.getByTestId("compose-subject").fill("Quote for the roof");
  await page.getByTestId("compose-body").fill("Can you do it by March?");
  await page.keyboard.press("Control+Shift+H");
  await expect(page.getByTestId("compose-remind-input")).toBeFocused();
  await snap(page, testInfo, "compose-remind");
  await page.getByTestId("compose-remind-input").fill("in 2 hours");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("compose-remind")).toHaveCount(0);
  await expect(page.getByTestId("compose-reminder")).toContainText("if nobody replies");
  await expect(page.getByTestId("compose-body")).toBeFocused();
  await snap(page, testInfo, "compose-reminder");
  await page.keyboard.press("Control+Enter");

  // Through a draft: the only way Graph says which conversation it's in.
  await expect.poll(() => fake.state.sent.filter((s: any) => s.kind === "new").length, { timeout: 10_000 }).toBe(1);
  const conversation = (await fake.control(`message?id=${fake.state.sent.find((s: any) => s.kind === "new")!.id}`)).conversationId as string;
  await closed(page, "composer");
  await go(page, "h", "snoozed");
  await expect(row(page, conversation)).toContainText("To priya@fabrikam.io", { timeout: 10_000 });
  await expect(row(page, conversation).getByTestId("thread-if-no-reply")).toBeVisible();
  await snap(page, testInfo, "waiting-for-a-reply");

  await remindSoon(page, conversation);
  await goInbox(page);
  await syncNow(page, fake);
  const first = page.getByTestId("thread-row").first();
  await expect(first).toHaveAttribute("data-conversation-id", conversation, { timeout: 10_000 });
  await expect(first.getByTestId("thread-no-reply")).toBeVisible();
  await expect(first).toContainText("To priya@fabrikam.io");
  await expect.poll(async () => (await toasts(app)).map((t) => t.title)).toContain("No reply: Quote for the roof");
  await selectWithKeys(page, conversation);
  await snap(page, testInfo, "no-reply");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("reader-reminder")).toContainText("Nobody has replied yet.");
  await page.keyboard.press("Escape");

  // e is done with it, z isn't.
  await page.keyboard.press("e");
  await expect(row(page, conversation)).toHaveCount(0);
  await expect(page.getByTestId("toast")).toContainText("Reminder removed");
  await page.keyboard.press("z");
  await expect(row(page, conversation).getByTestId("thread-no-reply")).toBeVisible();

  // The reply takes its place.
  await fake.control("deliver", { subject: "RE: Quote for the roof", conversationId: conversation, from: ["Priya Nair", "priya@fabrikam.io"] });
  await syncNow(page, fake);
  await expect(row(page, conversation)).toContainText("Priya Nair");
  await expect(row(page, conversation).getByTestId("thread-no-reply")).toHaveCount(0);
});

test("in Snoozed, h and e change the reminder and leave the mail in the inbox", async ({ inbox: page }) => {
  await selectWithKeys(page, "conv-plain");
  await page.keyboard.press("H");
  await preset(page, "week").click();
  await expect(page.getByTestId("toast")).toContainText("You'll be reminded");
  await go(page, "h", "snoozed");
  await expect(row(page, "conv-plain").getByTestId("thread-if-no-reply")).toBeVisible();
  await page.keyboard.press("h");
  await page.getByTestId("snooze-input").fill("in 3 hours");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("Snoozed until");
  await expect(row(page, "conv-plain").getByTestId("thread-if-no-reply")).toBeVisible();
  await page.keyboard.press("e");
  await expect(page.getByTestId("toast")).toContainText("Reminder removed");
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await goInbox(page);
  await expect(row(page, "conv-plain")).toBeVisible();
});

test("with Snoozed behind it, a conversation from Recent Opens is archived and snoozed like any other", async ({ inbox: page }) => {
  for (const id of ["conv-plain", "conv-hostile"]) {
    await row(page, id).click();
    await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", id);
    await page.getByTestId("reader-back").click();
  }
  await go(page, "h", "snoozed");
  await showRecentPane(page);
  const recent = (id: string) => page.locator(`[data-testid=recent-item][data-conversation-id="${id}"]`);
  await recent("conv-plain").click();
  await expect(page.getByTestId("reader-toolbar")).toContainText("From Recent Opens");
  await page.keyboard.press("e");
  await expect(page.getByTestId("toast")).toContainText("Archived");
  await recent("conv-hostile").click();
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "conv-hostile");
  await page.keyboard.press("h");
  await page.getByTestId("snooze-input").fill("in 3 hours");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("Snoozed until");
  await goInbox(page);
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await expect(row(page, "conv-hostile")).toHaveCount(0);
});

test("H sets, changes and removes a conversation's reminder, and leaves it where it is", async ({ inbox: page }, testInfo) => {
  await selectWithKeys(page, "conv-plain");
  await page.keyboard.press("H");
  await expect(page.getByTestId("snooze-preset").first()).toHaveAttribute("data-id", "day");
  await snap(page, testInfo, "remind-picker");
  await preset(page, "week").click();
  await expect(page.getByTestId("toast")).toContainText("You'll be reminded");
  await expect(row(page, "conv-plain")).toBeVisible();
  await expect(selectedRow(page)).toHaveAttribute("data-conversation-id", "conv-plain");

  await page.keyboard.press("Enter");
  await expect(page.getByTestId("reader-reminder")).toContainText("if nobody replies");
  await snap(page, testInfo, "reader-reminder");
  await page.keyboard.press("H");
  await page.getByTestId("snooze-input").fill("in 3 hours");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("snooze")).toHaveCount(0);
  await page.keyboard.press("H");
  await preset(page, "remove").click();
  await expect(page.getByTestId("toast")).toContainText("Reminder removed");
  await expect(page.getByTestId("reader-reminder")).toHaveCount(0);
  await page.keyboard.press("z");
  await expect(page.getByTestId("reader-reminder")).toBeVisible();
  await page.getByTestId("reader-reminder-remove").click();
  await expect(page.getByTestId("reader-reminder")).toHaveCount(0);
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "conv-plain");
});

test("a reply on the server when it's due is found before the reminder comes up", async ({ inbox: page, fake, app }) => {
  await ask(page, fake);
  await go(page, "h", "snoozed");
  await remindSoon(page, "conv-ask");
  // Due, but PeetMail hasn't looked for a reply since.
  await page.waitForTimeout(1500);
  await expect(row(page, "conv-ask").getByTestId("thread-if-no-reply")).toBeVisible();
  await fake.control("deliver", { subject: "RE: Quote for the roof", conversationId: "conv-ask", from: ["Priya Nair", "priya@fabrikam.io"] });
  await syncNow(page, fake);
  await expect(page.getByTestId("thread-list-empty")).toBeVisible();
  await goInbox(page);
  await expect(row(page, "conv-ask")).toBeVisible();
  await expect(row(page, "conv-ask").getByTestId("thread-no-reply")).toHaveCount(0);
  expect((await toasts(app)).filter((t) => t.title.startsWith("No reply"))).toEqual([]);
});

test("in Snoozed, u brings a conversation back now and e drops its reminder", async ({ inbox: page, fake }) => {
  await ask(page, fake);
  await go(page, "t", "sent");
  await selectWithKeys(page, "conv-ask");
  await page.keyboard.press("H");
  await preset(page, "week").click();
  await go(page, "h", "snoozed");
  await expect(row(page, "conv-ask")).toBeVisible();
  await page.keyboard.press("e");
  await expect(page.getByTestId("toast")).toContainText("Reminder removed");
  await expect(row(page, "conv-ask")).toHaveCount(0);
  await page.keyboard.press("z");
  await expect(row(page, "conv-ask")).toBeVisible();
  await page.keyboard.press("u");
  await expect(row(page, "conv-ask")).toHaveCount(0);
  await goInbox(page);
  await expect(page.getByTestId("thread-row").first()).toHaveAttribute("data-conversation-id", "conv-ask");

  // Snoozing it there puts the reminder off.
  await selectWithKeys(page, "conv-ask");
  await page.keyboard.press("h");
  await preset(page, "nextweek").click();
  await expect(row(page, "conv-ask")).toHaveCount(0);
  await go(page, "h", "snoozed");
  await expect(row(page, "conv-ask").getByTestId("thread-if-no-reply")).toBeVisible();
  expect(fake.state.sent.filter((s: any) => s.kind === "move")).toEqual([]);
});

test.describe("with time to undo a send", () => {
  test.use({ undoSendSecs: 5 });

  test("the reminder stays with a draft and with a send taken back", async ({ inbox: page, fake }) => {
    await page.keyboard.press("c");
    await page.getByTestId("compose-to").fill("priya@fabrikam.io");
    await page.getByTestId("compose-subject").fill("Roof");
    await page.keyboard.press("Control+Shift+H");
    await page.getByTestId("compose-remind-preset").last().click();
    const reminder = await page.getByTestId("compose-reminder").innerText();
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("composer")).toHaveCount(0);
    await go(page, "d", "drafts");
    await page.getByTestId("draft-row").first().click();
    await expect(page.getByTestId("compose-reminder")).toHaveText(reminder);
    await page.keyboard.press("Control+Enter");
    await expect(page.getByTestId("composer")).toHaveCount(0);
    await page.keyboard.press("z");
    await expect(page.getByTestId("compose-reminder")).toHaveText(reminder);
    await page.getByTestId("compose-reminder-remove").click();
    await expect(page.getByTestId("compose-reminder")).toHaveCount(0);

    // Without one it's the one-call send again. A reminder before the time it goes is refused.
    await page.keyboard.press("Control+Shift+H");
    await page.getByTestId("compose-remind-input").fill("in 1 hour");
    await page.keyboard.press("Enter");
    await page.keyboard.press("Control+Shift+Enter");
    await page.getByTestId("compose-later-input").fill("in 2 hours");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("toast")).toContainText("before it's sent");
    await expect(page.getByTestId("composer")).toBeVisible();
    expect(fake.state.sent.filter((s: any) => s.kind === "new")).toEqual([]);
  });
});

test.describe("from Gmail", () => {
  test.use({ withGmail: true });

  test("a message sent with a reminder waits for its reply too", async ({ inbox: page, gmail }) => {
    await openSettings(page, "apps");
    await page.getByTestId("google-client-id").fill(GOOGLE_CLIENT_ID);
    await page.getByTestId("google-client-secret").fill(GOOGLE_CLIENT_SECRET);
    await page.getByTestId("google-client-save").click();
    await showSettingsPage(page, "accounts");
    await page.getByTestId("account-add-google").click();
    await expect(page.locator(`[data-testid=account-row][data-email="${GMAIL_ACCOUNT.email}"]`)).toBeVisible({ timeout: 15_000 });
    await page.keyboard.press("Escape");
    await waitForSyncIdle(page);
    await expect(row(page, "g-thread-trip")).toBeVisible({ timeout: 15_000 });

    await page.keyboard.press("c");
    await page.getByTestId("compose-from").selectOption({ label: `${GMAIL_ACCOUNT.name} <${GMAIL_ACCOUNT.email}>` });
    await page.getByTestId("compose-to").fill("kim@friends.example");
    await page.getByTestId("compose-subject").fill("Friday?");
    await page.getByTestId("compose-body").fill("Shall we?");
    await page.keyboard.press("Control+Shift+H");
    await page.getByTestId("compose-remind-preset").first().click();
    await page.keyboard.press("Control+Enter");
    await expect.poll(() => gmail.state.sent.filter((s) => s.kind === "send").length, { timeout: 15_000 }).toBe(1);
    await closed(page, "composer");
    await go(page, "h", "snoozed");
    await expect(page.getByTestId("thread-row")).toContainText("Friday?", { timeout: 15_000 });
    await expect(page.getByTestId("thread-if-no-reply")).toBeVisible();
  });
});

test.describe("on a phone", () => {
  test.use({ phone: true });

  test("the menu under a conversation sets a reminder", async ({ inbox: page }, testInfo) => {
    await row(page, "conv-plain").click();
    await page.getByTestId("reader-more").click();
    await page.getByTestId("reader-remind").click();
    await preset(page, "week").click(); // "days" isn't there on a Friday: it's Monday then
    await expect(page.getByTestId("reader-reminder")).toContainText("if nobody replies");
    await snap(page, testInfo, "phone-reminder");
  });
});
