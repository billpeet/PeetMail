// Gmail labels: coming in with mail, opening one (g l), putting them on and taking them off (l),
// making one, and finding mail by them.
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { Page } from "@playwright/test";
import { GMAIL_ACCOUNT, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET } from "../harness/fake-gmail.ts";
import { test, expect, openSettings, row, selectWithKeys, showSettingsPage, snap, waitForSyncIdle } from "./fixtures";

test.use({ withGmail: true });

type Gmail = Parameters<Parameters<typeof test>[2]>[0]["gmail"];

const labelsOf = async (gmail: Gmail, id: string) => (await gmail.control(`message?id=${id}`)).labelIds as string[];
const DAY = 24 * 3600_000;

/** Clients/Acme, on the trip's first message, and To do (green), on the archived statement; then signs in. */
async function start(page: Page, gmail: Gmail) {
  const acme = (await gmail.control("new-label", { name: "Clients/Acme" })).id as string;
  const todo = (await gmail.control("new-label", { name: "To do", color: "#16a765" })).id as string;
  await gmail.control("label", { id: "g-1", add: [acme] });
  await gmail.control("label", { id: "g-7", add: [todo] });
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
  return { acme, todo };
}

async function syncGmail(page: Page, gmail: Gmail) {
  const before = gmail.state.requests.length;
  await page.keyboard.press("Control+r");
  await expect.poll(() => gmail.state.requests.slice(before).some((r) => r.path.endsWith("/history"))).toBe(true);
  await waitForSyncIdle(page);
}

const chips = (page: Page, conversation: string) => row(page, conversation).getByTestId("label-chip");

/** l, then what to type. */
async function pick(page: Page, typed: string) {
  await page.keyboard.press("l");
  await expect(page.getByTestId("folder-input")).toBeFocused();
  await page.keyboard.type(typed);
}

async function openLabel(page: Page, typed: string, title: string) {
  await page.keyboard.press("g");
  await page.keyboard.press("l");
  await expect(page.getByTestId("folder-input")).toBeFocused();
  await page.keyboard.type(typed);
  await expect(page.getByTestId("folder-item").first()).toContainText(title);
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("mailbox-title")).toHaveText(title);
}

test("labels show on mail and open with g l, and follow what changes in Gmail", async ({ inbox: page, gmail }, testInfo) => {
  const { acme, todo } = await start(page, gmail);
  await expect(chips(page, "g-thread-trip")).toHaveText(["Acme"]);
  await expect(page.getByTestId("rail-folders")).toHaveAttribute("aria-label", "Labels");

  await page.getByTestId("rail-folders").click();
  await expect(page.getByTestId("folder-name")).toHaveText(["Acme", "To do"]);
  await expect(page.getByTestId("folder-item").first()).toContainText("in Clients");
  await expect(page.getByTestId("folder-item").nth(1).locator("span").first()).toHaveCSS("background-color", "rgb(22, 167, 101)");
  await snap(page, testInfo, "label-picker");
  await page.keyboard.press("Escape");

  // The whole conversation, though one message has it; archived mail too.
  await openLabel(page, "clients/ac", "Acme");
  await expect(page.getByTestId("thread-row")).toHaveCount(1);
  await expect(chips(page, "g-thread-trip")).toHaveCount(0); // it's on everything here
  await openLabel(page, "to", "To do");
  await expect(row(page, "g-thread-old-archived")).toBeVisible();

  await gmail.control("rename-label", { id: todo, name: "Later" });
  await gmail.control("deliver", { id: "g-filtered", threadId: "g-thread-filtered", subject: "Filed by a filter", labelIds: ["UNREAD", todo] });
  await gmail.control("label", { id: "g-7", remove: [todo] });
  await syncGmail(page, gmail);
  await expect(page.getByTestId("mailbox-title")).toHaveText("Later");
  await expect(page.getByTestId("thread-row")).toHaveCount(1);
  await expect(row(page, "g-thread-filtered")).toBeVisible();

  // Deleted in Gmail while it's open: back to the inbox.
  await gmail.control("delete-label", { id: todo });
  await syncGmail(page, gmail);
  await expect(page.getByTestId("splits")).toBeVisible();
  await gmail.control("label", { id: "g-1", remove: [acme] });
  await syncGmail(page, gmail);
  await expect(chips(page, "g-thread-trip")).toHaveCount(0);
});

test("l puts a label on a conversation and takes it off; z undoes either", async ({ inbox: page, gmail }, testInfo) => {
  const { acme, todo } = await start(page, gmail);
  await row(page, "g-thread-trip").click();
  await expect(page.getByTestId("reader-labels")).toHaveText("Acme");
  await page.keyboard.press("l");
  // What it has comes first, ticked.
  await expect(page.getByTestId("folder-name").first()).toHaveText("Acme");
  await expect(page.getByTestId("folder-item").first()).toHaveAttribute("data-on", "all");
  await snap(page, testInfo, "label-apply");
  await page.keyboard.type("to d");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("Added To do");
  await expect(page.getByTestId("reader-labels").getByTestId("label-chip")).toHaveText(["Acme", "To do"]);
  // On your own message in it too, as in Gmail; and it stays in the inbox.
  for (const id of ["g-1", "g-2", "g-6"]) await expect.poll(() => labelsOf(gmail, id), { timeout: 10_000 }).toContain(todo);
  expect(await labelsOf(gmail, "g-2")).toContain("INBOX");
  await syncGmail(page, gmail);
  await expect(page.getByTestId("reader-labels").getByTestId("label-chip")).toHaveCount(2);

  await pick(page, "acme");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("Removed Clients/Acme");
  await expect.poll(() => labelsOf(gmail, "g-1"), { timeout: 10_000 }).not.toContain(acme);
  await page.keyboard.press("z");
  await expect(page.getByTestId("reader-labels")).toContainText("Acme");
  await expect.poll(() => labelsOf(gmail, "g-1"), { timeout: 10_000 }).toContain(acme);
  expect(await labelsOf(gmail, "g-2")).not.toContain(acme); // it never had it

  // Its name opens it.
  await page.getByTestId("reader-labels").getByTestId("label-chip").first().click();
  await expect(page.getByTestId("mailbox-title")).toHaveText("Acme");
});

test("Ctrl+Enter labels and archives in one step, and a new name makes a label", async ({ inbox: page, gmail }) => {
  await start(page, gmail);
  await selectWithKeys(page, "g-thread-photos");
  await pick(page, "Family / Photos");
  await expect(page.getByTestId("folder-new")).toContainText("Family/Photos");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByTestId("toast")).toContainText("Moved to Family/Photos");
  await expect(row(page, "g-thread-photos")).toHaveCount(0);
  const made = gmail.state.labels.find((l) => l.name === "Family/Photos")!;
  await expect.poll(async () => (await labelsOf(gmail, "g-4")).sort(), { timeout: 10_000 }).toEqual(["CATEGORY_PERSONAL", made.id, "UNREAD"].sort());

  await openLabel(page, "photos", "Photos");
  await expect(row(page, "g-thread-photos")).toBeVisible();
  // Archived already; l can put it back in the inbox.
  await pick(page, "inbox");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("Moved to Inbox");
  await expect.poll(() => labelsOf(gmail, "g-4"), { timeout: 10_000 }).toContain("INBOX");
  expect(await labelsOf(gmail, "g-4")).toContain(made.id);

  // Taken off in its own view, it leaves that.
  await expect(row(page, "g-thread-photos")).toBeVisible();
  await page.keyboard.press("l");
  await expect(page.getByTestId("folder-name").first()).toHaveText("Photos");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("thread-list-empty")).toHaveText("No mail with this label from the last 90 days.");
});

test("a label that's gone from Gmail comes off here again, and mail moved to it stays put", async ({ inbox: page, gmail }) => {
  const { acme, todo } = await start(page, gmail);
  await selectWithKeys(page, "g-thread-photos");
  gmail.state.labels = gmail.state.labels.filter((l) => l.id !== todo); // deleted a moment ago
  await pick(page, "to do");
  await page.keyboard.press("Enter");
  await expect(chips(page, "g-thread-photos")).toHaveText(["To do"]);
  await expect(page.getByTestId("toast").filter({ hasText: "Invalid label" })).toBeVisible({ timeout: 10_000 });
  await expect(chips(page, "g-thread-photos")).toHaveCount(0);

  gmail.state.labels = gmail.state.labels.filter((l) => l.id !== acme);
  await pick(page, "acme");
  await page.keyboard.press("Control+Enter");
  await expect(row(page, "g-thread-photos")).toHaveCount(0);
  await expect(row(page, "g-thread-photos")).toBeVisible({ timeout: 10_000 });
  await waitForSyncIdle(page);
  expect(await labelsOf(gmail, "g-4")).toContain("INBOX");
});

test("label: finds mail here and, for older mail, in Gmail", async ({ inbox: page, gmail }) => {
  const { acme } = await start(page, gmail);
  await gmail.control("deliver", { id: "g-old", threadId: "g-thread-older", subject: "First order", internalDate: Date.now() - 200 * DAY, labelIds: [acme] });
  await page.keyboard.press("/");
  await page.getByTestId("search-input").fill("label:acme");
  await expect(row(page, "g-thread-trip")).toBeVisible();
  await expect(page.getByTestId("thread-row")).toHaveCount(1);
  await page.keyboard.press("Control+Enter");
  await expect(row(page, "g-thread-older")).toBeVisible();
  await expect(chips(page, "g-thread-older")).toHaveText(["Acme"]);
});

test("mail synced before PeetMail kept labels gets them once", async ({ inbox: page, gmail, app }) => {
  const { acme } = await start(page, gmail);
  const db = new DatabaseSync(join(app.dataDir, "peetmail.db"));
  db.exec("PRAGMA busy_timeout = 5000; DELETE FROM message_labels; DELETE FROM settings WHERE key LIKE 'gmail_labels:%'");
  db.close();
  const listings = () => gmail.state.requests.filter((r) => r.query.includes(`labelIds=${acme}`)).length;
  expect(listings()).toBe(0); // the first sync has them with the mail
  await syncGmail(page, gmail);
  await expect(chips(page, "g-thread-trip")).toHaveText(["Acme"]);
  await syncGmail(page, gmail);
  expect(listings()).toBe(1);
});
