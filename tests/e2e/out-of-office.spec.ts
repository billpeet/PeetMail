import { test, expect, snap, openSettings, showSettingsPage } from "./fixtures";
import type { Page } from "@playwright/test";
import { GMAIL_ACCOUNT, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET } from "../harness/fake-gmail.ts";

const card = (page: Page, email?: string) => page.locator(`[data-testid=out-of-office]${email ? `[data-email="${email}"]` : ""}`);
const message = (page: Page, which: "ooo-message" | "ooo-external") => page.getByTestId(which).getByTestId("rich-editor");

test("out-of-office replies are set in Outlook, and the footer says while they're on", async ({ inbox: page, fake }, testInfo) => {
  await expect(page.getByTestId("footer-out-of-office")).toHaveCount(0);
  // Nothing is asked before the permission is given.
  expect(fake.state.requests.some((r) => r.path.includes("mailboxSettings"))).toBe(false);
  await openSettings(page, "away");
  await expect(page.getByTestId("ooo-status")).toContainText("needs your permission");
  await page.getByTestId("ooo-connect").click();
  const form = page.getByTestId("ooo-form");
  await expect(form).toBeVisible({ timeout: 15_000 });

  // It needs something to say.
  await page.getByTestId("ooo-on").check();
  await page.getByTestId("ooo-save").click();
  await expect(page.getByTestId("ooo-error")).toContainText("Write a message first.");
  await message(page, "ooo-message").fill("Back on Monday. Sam has my jobs.");
  await expect(page.getByTestId("ooo-error")).toHaveCount(0);
  await page.getByTestId("ooo-separate").check();
  await message(page, "ooo-external").fill("I'm away until Monday.");
  await snap(page, testInfo, "out-of-office");
  await page.getByTestId("ooo-save").click();
  await expect(form).toHaveCount(0);
  await expect(page.getByTestId("ooo-status")).toContainText("On until you turn it off · Saved");
  expect(fake.state.automaticReplies).toMatchObject({ status: "alwaysEnabled", externalAudience: "all" });
  expect(fake.state.automaticReplies.internalReplyMessage).toContain("Sam has my jobs.");
  expect(fake.state.automaticReplies.externalReplyMessage).toContain("until Monday.");
  expect(fake.state.automaticReplies.externalReplyMessage).not.toContain("Sam");

  // The footer brings you back to it.
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("footer-out-of-office")).toBeVisible();
  await snap(page, testInfo, "out-of-office-footer");
  await page.getByTestId("footer-out-of-office").click();

  // For next week only: on, but not yet. The messages go back exactly as they were.
  const before = { ...fake.state.automaticReplies };
  await page.getByTestId("ooo-edit").click();
  await expect(message(page, "ooo-message")).toHaveText("Back on Monday. Sam has my jobs.");
  const day = (n: number) => { const d = new Date(Date.now() + n * 86_400_000); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}T09:00`; };
  await page.getByTestId("ooo-start").fill(day(7));
  await page.getByTestId("ooo-save").click();
  await expect(page.getByTestId("ooo-error")).toContainText("Choose when it ends too.");
  await page.getByTestId("ooo-end").fill(day(14));
  await page.getByTestId("ooo-save").click();
  await expect(page.getByTestId("ooo-status")).toContainText("Starts ");
  expect(fake.state.automaticReplies).toMatchObject({
    status: "scheduled", internalReplyMessage: before.internalReplyMessage, externalReplyMessage: before.externalReplyMessage,
    scheduledStartDateTime: { dateTime: new Date(day(7)).toISOString().slice(0, 19), timeZone: "UTC" },
  });
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("footer-out-of-office")).toHaveCount(0);
});

test("what an out-of-office reply says is what the boxes show, for people outside too", async ({ inbox: page, fake }) => {
  Object.assign(fake.state.automaticReplies, { status: "alwaysEnabled", externalAudience: "all", internalReplyMessage: "<p>Away</p>", externalReplyMessage: "<p>Away</p>" });
  await openSettings(page, "away");
  await page.getByTestId("ooo-connect").click();
  const form = page.getByTestId("ooo-form");
  await expect(form).toBeVisible({ timeout: 15_000 });

  // It starts as a copy. What's written in the first after that doesn't get out.
  await page.getByTestId("ooo-separate").check();
  await expect(message(page, "ooo-external")).toHaveText("Away");
  await message(page, "ooo-message").fill("Door code 4411");
  await expect(message(page, "ooo-external")).toHaveText("Away");
  // Turned off and on again, both still show what's going to be saved.
  await page.getByTestId("ooo-on").uncheck();
  await page.getByTestId("ooo-on").check();
  await expect(message(page, "ooo-message")).toHaveText("Door code 4411");
  await expect(message(page, "ooo-external")).toHaveText("Away");

  // A link is only a link: nothing is turned on until Save.
  await message(page, "ooo-message").press("Control+k");
  await page.getByTestId("ooo-message").getByTestId("rich-link-input").fill("example.com");
  await page.getByTestId("ooo-message").getByTestId("rich-link-input").press("Enter");
  await expect(page.getByTestId("rich-link-input")).toHaveCount(0);
  await expect(form).toBeVisible();
  expect(fake.state.automaticReplies.internalReplyMessage).toBe("<p>Away</p>");

  await page.getByTestId("ooo-save").click();
  await expect(form).toHaveCount(0);
  expect(fake.state.automaticReplies.internalReplyMessage).toContain("4411");
  expect(fake.state.automaticReplies.externalReplyMessage).toContain("Away");
  expect(fake.state.automaticReplies.externalReplyMessage).not.toContain("4411");
});

test("a reply changed in Outlook while the form was open isn't saved over: you see it first", async ({ inbox: page, fake }) => {
  Object.assign(fake.state.automaticReplies, { status: "alwaysEnabled", externalAudience: "none", internalReplyMessage: "<p>Away</p>", externalReplyMessage: "" });
  await openSettings(page, "away");
  await page.getByTestId("ooo-connect").click();
  await expect(page.getByTestId("ooo-form")).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTestId("ooo-audience")).toHaveValue("none");
  Object.assign(fake.state.automaticReplies, { externalAudience: "all", externalReplyMessage: "<p>For everyone</p>" });
  await message(page, "ooo-message").fill("Door code 4411");
  await page.getByTestId("ooo-save").click();
  await expect(page.getByTestId("ooo-error")).toContainText("changed in Outlook");
  expect(fake.state.automaticReplies.internalReplyMessage).toBe("<p>Away</p>");
  // What it says there now, with what you wrote.
  await expect(page.getByTestId("ooo-audience")).toHaveValue("all");
  await expect(message(page, "ooo-external")).toHaveText("For everyone");
  await expect(message(page, "ooo-message")).toHaveText("Door code 4411");
  await page.getByTestId("ooo-save").click();
  await expect(page.getByTestId("ooo-form")).toHaveCount(0);
  expect(fake.state.automaticReplies.internalReplyMessage).toContain("4411");
  expect(fake.state.automaticReplies.externalReplyMessage).toBe("<p>For everyone</p>");
});

test.describe("Gmail", () => {
  test.use({ withGmail: true });

  test("Gmail's vacation responder works the same way, keeping its subject", async ({ inbox: page, gmail }) => {
    await openSettings(page, "apps");
    await page.getByTestId("google-client-id").fill(GOOGLE_CLIENT_ID);
    await page.getByTestId("google-client-secret").fill(GOOGLE_CLIENT_SECRET);
    await page.getByTestId("google-client-save").click();
    await showSettingsPage(page, "accounts");
    await page.getByTestId("account-add-google").click();
    await expect(page.locator(`[data-testid=account-row][data-email="${GMAIL_ACCOUNT.email}"]`)).toBeVisible({ timeout: 15_000 });
    await showSettingsPage(page, "away");
    const mine = card(page, GMAIL_ACCOUNT.email);
    await mine.getByTestId("ooo-connect").click();
    await mine.getByTestId("ooo-on").check({ timeout: 15_000 });
    await message(page, "ooo-message").fill("On leave.");
    await mine.getByTestId("ooo-audience").selectOption("contacts");
    await expect(mine.getByTestId("ooo-separate")).toHaveCount(0);
    await mine.getByTestId("ooo-save").click();
    await expect(mine.getByTestId("ooo-status")).toContainText("On until you turn it off");
    expect(gmail.state.vacation).toMatchObject({ enableAutoReply: true, restrictToContacts: true, responseSubject: "Away from my desk" });
    expect(gmail.state.vacation.responseBodyHtml).toContain("On leave.");
    // It still has the permissions it had, with one more.
    expect(gmail.state.scopes.map((s) => s.split("/").pop())).toEqual(expect.arrayContaining(["gmail.modify", "calendar.events", "gmail.settings.basic"]));

    await mine.getByTestId("ooo-edit").click();
    await mine.getByTestId("ooo-on").uncheck();
    await mine.getByTestId("ooo-save").click();
    await expect(mine.getByTestId("ooo-status")).toContainText("Off");
    expect(gmail.state.vacation).toMatchObject({ enableAutoReply: false });
    expect(gmail.state.vacation.responseBodyHtml).toContain("On leave.");
  });
});
