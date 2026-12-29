// Outlook's own folders: finding and syncing them, opening one (g l), moving mail to one (l),
// what the triage keys do inside one, and announcing mail that rules file.
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { test, expect, openSettings, row, selectedRow, selectWithKeys, snap, syncNow, waitForSyncIdle } from "./fixtures";

type Fake = Parameters<Parameters<typeof test>[2]>[0]["fake"];
type App = Parameters<Parameters<typeof test>[2]>[0]["app"];

const DAY = 24 * 3600_000;
const daysAgo = (n: number) => new Date(Date.now() - n * DAY).toISOString();
const folderOf = async (fake: Fake, id: string) => (await fake.control(`message?id=${id}`)).parentFolderId as string;

/** Clients, Clients / Acme and Inbox / Travel, with a message a rule filed in Acme. */
async function makeFolders(page: Page, fake: Fake) {
  const clients = (await fake.control("folder", { name: "Clients" })).id as string;
  const acme = (await fake.control("folder", { name: "Acme", parent: clients })).id as string;
  const travel = (await fake.control("folder", { name: "Travel", parent: "inbox" })).id as string;
  const { ids } = await fake.control("deliver", { subject: "Acme purchase order", folder: acme, conversationId: "conv-po", from: ["Wile Coyote", "wile@acme.example"], receivedAt: daysAgo(1) });
  await syncNow(page, fake);
  await waitForSyncIdle(page);
  return { clients, acme, travel, po: ids[0] as string };
}

const names = (page: Page) => page.getByTestId("folder-name").allTextContents();

async function openFolder(page: Page, typed: string, title: string) {
  await page.keyboard.press("g");
  await page.keyboard.press("l");
  await expect(page.getByTestId("folder-input")).toBeFocused();
  await page.keyboard.type(typed);
  await expect(page.getByTestId("folder-item").first()).toContainText(title);
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("mailbox-title")).toHaveText(title);
}

async function moveTo(page: Page, typed: string) {
  await page.keyboard.press("l");
  await expect(page.getByTestId("folder-input")).toBeFocused();
  await page.keyboard.type(typed);
  await page.keyboard.press("Enter");
}

const deltasOf = (fake: Fake, since: number, id: string) => fake.requestsSince(since).filter((r) => r.path.includes(`/mailFolders/${id}/messages/delta`)).length;

test("g l opens a nested Outlook folder by name; its mail is in All mail and search too", async ({ inbox: page, fake }, testInfo) => {
  await expect(page.getByTestId("rail-folders")).toHaveCount(0); // nothing to open yet
  await fake.control("folder", { name: "Secret", hidden: true });
  await fake.control("folder", { name: "Weekly digests", search: true });
  await fake.control("folder", { name: "Thrown away", parent: "deleteditems" });
  await makeFolders(page, fake);

  await page.getByTestId("rail-folders").click();
  await expect(page.getByTestId("folder-item")).toHaveCount(3);
  // By path. Not Outlook's own folders (Drafts and so on, whatever they're called), hidden
  // ones, saved searches or deleted folders.
  expect(await names(page)).toEqual(["Clients", "Acme", "Travel"]);
  await expect(page.getByTestId("folder-item").nth(1)).toContainText("in Clients");
  await expect(page.getByTestId("folder-item").nth(1).getByTestId("folder-unread")).toHaveText("1");
  await snap(page, testInfo, "folder-picker");
  await page.keyboard.press("Escape");

  await openFolder(page, "acm", "Acme");
  await expect(page.getByTestId("mailbox-title")).toHaveAttribute("title", "In Clients");
  await expect(page.getByTestId("rail-folders")).toHaveAttribute("data-active", "true");
  await expect(page.getByTestId("thread-row")).toHaveCount(1);
  await expect(row(page, "conv-po")).toBeVisible();
  await snap(page, testInfo, "folder-view");

  await openFolder(page, "trav", "Travel");
  await expect(page.getByTestId("thread-list-empty")).toHaveText("No mail in this folder from the last 90 days.");

  await page.keyboard.press("g");
  await page.keyboard.press("a");
  await expect(row(page, "conv-po")).toBeVisible();
  await page.keyboard.press("g");
  await page.keyboard.press("e");
  await expect(page.getByTestId("mailbox-title")).toHaveText("Done");
  await expect(row(page, "conv-po")).toHaveCount(0); // filed, not archived
  await page.keyboard.press("/");
  await page.getByTestId("search-input").fill("purchase");
  await expect(row(page, "conv-po")).toBeVisible();
});

test("l files a conversation, z takes it back, and the server follows", async ({ inbox: page, fake }, testInfo) => {
  const { acme } = await makeFolders(page, fake);
  await row(page, "conv-plain").click();
  await expect(page.getByTestId("reader-move")).toHaveAttribute("title", "Move to folder (L)");
  await page.keyboard.press("l");
  await expect(page.getByTestId("folder-target")).toHaveText("Weekend plans");
  await expect(page.getByTestId("folder-name")).toHaveText(["Done", "Clients", "Acme", "Travel"]); // not Inbox: it's there already
  await snap(page, testInfo, "move-picker");
  await page.keyboard.type("acme");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("Moved to Acme");
  await page.keyboard.press("Escape");
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await expect.poll(() => folderOf(fake, "msg-plain"), { timeout: 10_000 }).toBe(acme);

  await openFolder(page, "acme", "Acme");
  await expect(row(page, "conv-plain")).toBeVisible();
  await page.keyboard.press("z");
  await expect(page.getByTestId("toast")).toContainText("Undid: moved to Acme");
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await expect.poll(() => folderOf(fake, "msg-plain"), { timeout: 10_000 }).toBe("AAMkAGI2-inbox");

  // Back to the inbox from a folder.
  await row(page, "conv-po").click();
  await moveTo(page, "inbox");
  await expect(page.getByTestId("toast")).toContainText("Moved to Inbox");
  await expect(page.getByTestId("thread-list-empty")).toBeVisible();
  await page.keyboard.press("g");
  await page.keyboard.press("i");
  await expect(row(page, "conv-po")).toBeVisible();
});

test("Enter in the picker waits for a folder that's only just synced", async ({ inbox: page, fake }) => {
  await page.evaluate(() => {
    const real = window.fetch;
    window.fetch = async (...args) => {
      const res = await real(...args);
      if (String(args[0]).includes("list_mail_folders")) await new Promise((r) => setTimeout(r, 1500));
      return res;
    };
  });
  const { clients } = await makeFolders(page, fake);
  await row(page, "conv-plain").click();
  await page.keyboard.press("l");
  await expect(page.getByTestId("folder-input")).toBeFocused();
  await page.keyboard.type("clients");
  await page.keyboard.press("ArrowDown"); // nothing to go down to yet
  expect(await page.getByTestId("folder-none").textContent()).toContain("No matching folder"); // the list is still the old one
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("Moved to Clients");
  await expect.poll(() => folderOf(fake, "msg-plain"), { timeout: 10_000 }).toBe(clients);
});

test("a conversation filed in a folder that's just been deleted comes back to the inbox", async ({ inbox: page, fake }) => {
  const { clients } = await makeFolders(page, fake);
  await row(page, "conv-plain").click();
  await moveTo(page, "clients");
  await expect(page.getByTestId("toast")).toContainText("Moved to Clients");
  await page.keyboard.press("Escape");
  await fake.control("folder", { id: clients, gone: true }); // before the move goes out
  await expect(page.getByTestId("toast")).toContainText("Couldn't sync a change", { timeout: 10_000 });
  await expect(row(page, "conv-plain")).toBeVisible({ timeout: 10_000 });
});

test("snoozed mail filed in a folder that's just been deleted goes back to Snoozed", async ({ inbox: page, fake }) => {
  const { clients } = await makeFolders(page, fake);
  await selectWithKeys(page, "conv-plain");
  await page.keyboard.press("h");
  await page.getByTestId("snooze-preset").and(page.locator("[data-id=tomorrow]")).click();
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await expect.poll(() => folderOf(fake, "msg-plain"), { timeout: 10_000 }).not.toBe("AAMkAGI2-inbox");
  await page.keyboard.press("g");
  await page.keyboard.press("h");
  await expect(row(page, "conv-plain")).toBeVisible();
  await row(page, "conv-plain").click();
  await moveTo(page, "clients");
  await fake.control("folder", { id: clients, gone: true }); // before the move goes out
  await expect(page.getByTestId("toast")).toContainText("Couldn't sync a change", { timeout: 10_000 });
  await syncNow(page, fake);
  await page.keyboard.press("Escape");
  await page.keyboard.press("g");
  await page.keyboard.press("h");
  await expect(row(page, "conv-plain")).toBeVisible();
});

test("undoing that at once, before the move goes out, puts it back", async ({ inbox: page, fake }) => {
  const { clients } = await makeFolders(page, fake);
  await fake.control("folder", { id: clients, gone: true });
  await row(page, "conv-plain").click();
  await moveTo(page, "clients");
  await expect(page.getByTestId("toast")).toContainText("Moved to Clients");
  await page.keyboard.press("z");
  await expect(page.getByTestId("toast")).toContainText("Undid");
  await page.keyboard.press("Escape");
  await syncNow(page, fake);
  await waitForSyncIdle(page);
  await expect(row(page, "conv-plain")).toBeVisible();
  expect(await folderOf(fake, "msg-plain")).toBe("AAMkAGI2-inbox");
});

test("a folder that won't sync doesn't hold up the others or the calendar", async ({ inbox: page, fake }) => {
  const { clients, acme } = await makeFolders(page, fake);
  await fake.control("config", { failDelta: clients });
  await fake.control("deliver", { subject: "Stuck", folder: clients, conversationId: "conv-stuck" });
  await fake.control("deliver", { subject: "Not stuck", folder: acme, conversationId: "conv-free" });
  await openFolder(page, "acme", "Acme");
  const since = fake.state.requests.length;
  await syncNow(page, fake);
  await expect(row(page, "conv-free")).toBeVisible();
  await waitForSyncIdle(page);
  expect(deltasOf(fake, since, clients)).toBeGreaterThan(0);
  expect(fake.requestsSince(since).some((r) => r.path.includes("calendarView"))).toBe(true);

  await fake.control("config", { failDelta: "" });
  await openFolder(page, "clients", "Clients");
  await syncNow(page, fake);
  await expect(row(page, "conv-stuck")).toBeVisible();
});

test("a selection moves as one step", async ({ inbox: page, fake }) => {
  const { acme, clients } = await makeFolders(page, fake);
  await page.keyboard.press("J");
  await expect(page.getByTestId("selection-count")).toContainText("2 selected");
  const ids = await page.locator('[data-testid="thread-row"][data-checked="true"]').evaluateAll((els) => els.map((e) => (e as HTMLElement).dataset.conversationId!));
  await moveTo(page, "clients");
  await expect(page.getByTestId("toast")).toContainText("Moved 2 conversations to Clients");
  await expect(page.getByTestId("selection-count")).toHaveCount(0);
  const inClients = () => [...fake.state.messages.values()].filter((m: any) => m.parentFolderId === clients).map((m: any) => m.conversationId);
  await expect.poll(() => new Set(inClients()), { timeout: 10_000 }).toEqual(new Set(ids));
  await page.keyboard.press("z");
  await expect(page.getByTestId("toast")).toContainText("Undid: moved 2 conversations to Clients");
  await expect.poll(() => inClients().length, { timeout: 10_000 }).toBe(0);
  expect(await folderOf(fake, "msg-plain")).not.toBe(acme);
});

test("in a folder, e archives, # deletes and h snoozes what's in it; e elsewhere leaves it filed", async ({ inbox: page, fake }) => {
  const { acme, po } = await makeFolders(page, fake);
  await fake.control("deliver", { subject: "Re: Acme purchase order", conversationId: "conv-po" });
  await syncNow(page, fake);
  await expect(row(page, "conv-po")).toBeVisible(); // the reply is in the inbox
  await row(page, "conv-po").click();
  await page.keyboard.press("e");
  await expect(page.getByTestId("toast")).toContainText("Archived");
  await page.waitForTimeout(2500); // past the outbox's grace period
  expect(await folderOf(fake, po)).toBe(acme);
  await page.keyboard.press("Escape");

  await openFolder(page, "acme", "Acme");
  await expect(selectedRow(page)).toHaveAttribute("data-conversation-id", "conv-po");
  await page.keyboard.press("e");
  await expect(row(page, "conv-po")).toHaveCount(0);
  await expect.poll(() => folderOf(fake, po), { timeout: 10_000 }).toBe("AAMkAGI2-archive");
  await page.keyboard.press("z");
  await expect(row(page, "conv-po")).toBeVisible();
  await expect.poll(() => folderOf(fake, po), { timeout: 10_000 }).toBe(acme);

  await page.keyboard.press("h");
  await page.getByTestId("snooze-preset").first().click();
  await expect(page.getByTestId("toast")).toContainText("Snoozed until");
  await expect(row(page, "conv-po")).toHaveCount(0);
  await page.keyboard.press("z");
  await expect(row(page, "conv-po")).toBeVisible();

  await page.keyboard.press("#");
  await expect(page.getByTestId("toast")).toContainText("Deleted");
  await expect.poll(() => folderOf(fake, po), { timeout: 10_000 }).toBe("AAMkAGI2-deleted");
});

test("changes made in Outlook arrive, and folders with none aren't asked about", async ({ inbox: page, fake }) => {
  const { clients, acme, po } = await makeFolders(page, fake);
  await openFolder(page, "acme", "Acme");
  let since = fake.state.requests.length;
  await syncNow(page, fake);
  await waitForSyncIdle(page);
  expect(deltasOf(fake, since, acme)).toBe(0);
  expect(deltasOf(fake, since, "AAMkAGI2-inbox")).toBeGreaterThan(0);

  // Filed from the inbox elsewhere: it moves here as the same message (its row id stays).
  const idOf = () => page.evaluate(async () => (await (window as any).__TAURI_INTERNALS__.invoke("get_thread", { accountId: 1, conversationId: "conv-plain" })).map((m: any) => m.id));
  const before = await idOf();
  since = fake.state.requests.length;
  await fake.control("move", { id: "msg-plain", folder: acme });
  await syncNow(page, fake);
  await expect(row(page, "conv-plain")).toBeVisible();
  expect(await idOf()).toEqual(before);
  expect(deltasOf(fake, since, acme)).toBeGreaterThan(0);
  expect(deltasOf(fake, since, clients)).toBe(0);

  await fake.control("update", { id: po, fields: { isRead: true } });
  await fake.control("remove", { id: "msg-plain" });
  await syncNow(page, fake);
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await expect(row(page, "conv-po")).toHaveAttribute("data-unread", "false");

  // Renamed, then deleted while it's open.
  await fake.control("folder", { id: acme, name: "Acme Corp" });
  await syncNow(page, fake);
  await expect(page.getByTestId("mailbox-title")).toHaveText("Acme Corp");
  await fake.control("folder", { id: acme, parent: "deleteditems" });
  await syncNow(page, fake);
  await expect(page.getByTestId("splits")).toBeVisible();
  await page.keyboard.press("g");
  await page.keyboard.press("l");
  await expect(page.getByTestId("folder-item")).toHaveCount(2);
  expect(await names(page)).toEqual(["Clients", "Travel"]);
});

test("a message filed in a folder whose counts come out the same isn't lost", async ({ inbox: page, fake }) => {
  const { clients } = await makeFolders(page, fake);
  const { ids } = await fake.control("deliver", { subject: "Old contract", folder: clients, conversationId: "conv-old", receivedAt: daysAgo(2) });
  for (const id of [ids[0], "msg-plain"]) await fake.control("update", { id, fields: { isRead: true } });
  await syncNow(page, fake);
  await waitForSyncIdle(page);
  const idOf = () => page.evaluate(async () => (await (window as any).__TAURI_INTERNALS__.invoke("get_thread", { accountId: 1, conversationId: "conv-plain" })).map((m: any) => m.id));
  const before = await idOf();
  expect(before).toHaveLength(1);

  // One read message out and another in: still one message, none unread.
  await fake.control("move", { id: ids[0], folder: "archive" });
  await fake.control("move", { id: "msg-plain", folder: clients });
  await fake.control("config", { throttleBatched: 1 }); // asking where it went takes a second try
  const since = fake.state.requests.length;
  await syncNow(page, fake);
  await expect(row(page, "conv-plain")).toHaveCount(0);
  await waitForSyncIdle(page);
  expect(deltasOf(fake, since, clients)).toBe(0);
  expect(await idOf()).toEqual(before);
  await openFolder(page, "clients", "Clients");
  await expect(row(page, "conv-plain")).toBeVisible();
});

async function toasts(app: App): Promise<{ title: string }[]> {
  const raw = await readFile(join(app.dataDir, "notifications.jsonl"), "utf8").catch(() => "");
  return raw.split("\n").filter(Boolean).map((l) => JSON.parse(l));
}

test("mail a rule files is announced once that's turned on", async ({ inbox: page, app, fake }) => {
  const { acme } = await makeFolders(page, fake);
  await fake.control("deliver", { from: ["Quiet", "q@acme.example"], folder: acme });
  await syncNow(page, fake);
  await fake.control("deliver", { from: ["Priya Nair", "priya@fabrikam.io"] });
  await syncNow(page, fake);
  await expect.poll(async () => (await toasts(app)).map((t) => t.title)).toEqual(["Priya Nair"]);

  await openSettings(page, "notifications");
  await page.getByTestId("notify-folders").check();
  await page.keyboard.press("Escape");
  await fake.control("deliver", { from: ["Road Runner", "rr@acme.example"], folder: acme });
  await syncNow(page, fake);
  await expect.poll(async () => (await toasts(app)).map((t) => t.title)).toEqual(["Priya Nair", "Road Runner"]);
});

test.describe("on a phone", () => {
  test.use({ phone: true });

  test("the drawer opens a folder, and the reader's menu files a conversation", async ({ inbox: page, fake }, testInfo) => {
    const { acme } = await makeFolders(page, fake);
    await page.getByTestId("drawer-open").click();
    await page.getByTestId("drawer-folders").click();
    await page.getByTestId("folder-item").filter({ hasText: "Acme" }).click();
    await expect(page.getByTestId("mailbox-title")).toHaveText("Acme");
    await expect(row(page, "conv-po")).toBeVisible();
    await page.getByTestId("nav-mail").click(); // stays in the folder
    await expect(page.getByTestId("mailbox-title")).toHaveText("Acme");

    await page.getByTestId("drawer-open").click();
    await page.getByTestId("drawer-mailbox-inbox").click();
    await row(page, "conv-plain").click();
    await page.getByTestId("reader-more").click();
    await page.getByTestId("reader-move").click();
    await snap(page, testInfo, "move-picker-phone");
    await page.getByTestId("folder-item").filter({ hasText: "Acme" }).click();
    await expect(page.getByTestId("toast")).toContainText("Moved to Acme");
    await expect.poll(() => folderOf(fake, "msg-plain"), { timeout: 10_000 }).toBe(acme);
  });
});
