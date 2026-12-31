// Shared mailboxes: opened with your own account, at /users/{address} on Graph. In the fake each
// is a second mailbox (fake.addSharedMailbox), which checks the permissions Microsoft would.
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { closed, expect, openSettings, row, showSettingsPage, snap, syncNow, test, toasts, waitForQuiet, waitForSyncIdle } from "./fixtures";
import type { Page } from "@playwright/test";
import { makeMessage, type Sender } from "../harness/fixtures.ts";

const SUPPORT = { displayName: "Support", mail: "support@peetmail.test" };
const TO: Sender = [SUPPORT.displayName, SUPPORT.mail];
const h = 3_600_000;

type Fake = Parameters<Parameters<typeof test>[2]>[0]["fake"];
type Options = Parameters<Fake["addSharedMailbox"]>[2];

const share = (fake: Fake, options?: Options) =>
  fake.addSharedMailbox(
    SUPPORT,
    [
      makeMessage({ id: "support-1", conversationId: "support-conv-printer", sender: ["Ana Ruiz", "ana@fabrikam.io"], to: [TO], subject: "Printer on fire", receivedAt: Date.now() - 1 * h }),
      makeMessage({ id: "support-2", conversationId: "support-conv-invoice", sender: ["Olu Bello", "olu@contoso.com"], to: [TO], subject: "Where is my invoice", receivedAt: Date.now() - 5 * h }),
    ],
    options,
  );

const account = (page: Page, email = SUPPORT.mail) => page.locator(`[data-testid=account-row][data-email="${email}"]`);
const tab = (page: Page, name: string) => page.getByTestId("split-tab").filter({ hasText: name });
const sentOf = (f: { state: { sent: any[] } }, kind: string) => f.state.sent.filter((s) => s.kind === kind);

async function fillForm(page: Page, address: string) {
  await openSettings(page, "accounts");
  await page.getByTestId("shared-add").click();
  await expect(page.getByTestId("shared-address")).toBeFocused();
  await page.getByTestId("shared-address").fill(address);
}

/** Adds it with a tab of its own, and goes to that tab. */
async function addSupport(page: Page) {
  await fillForm(page, SUPPORT.mail);
  await page.keyboard.press("Enter");
  await expect(account(page)).toBeVisible({ timeout: 15_000 });
  await page.keyboard.press("Escape");
  await waitForSyncIdle(page);
  await tab(page, "Support").click();
  await expect(row(page, "support-conv-printer")).toBeVisible({ timeout: 15_000 });
}

test("a shared mailbox is added once you allow it, with a tab of its own; its mail is read, answered and filed there", async ({ inbox: page, app, fake }, testInfo) => {
  const support = (await share(fake)).fake;
  const signIns = fake.state.authorizations.length;
  await fillForm(page, "  Support@PeetMail.test ");
  await snap(page, testInfo, "shared-form");
  await page.getByTestId("shared-save").click();
  await expect(account(page)).toHaveAttribute("data-shared", "true", { timeout: 15_000 });
  await expect(page.getByTestId("shared-form")).toHaveCount(0);
  await snap(page, testInfo, "shared-accounts");
  const auth = fake.state.authorizations.slice(signIns);
  expect(auth).toHaveLength(1);
  expect(auth[0].login_hint).toBe("boris@peetmail.test");
  expect(auth[0].scope.split(" ")).toEqual(expect.arrayContaining(["Mail.ReadWrite", "Calendars.ReadWrite", "Mail.ReadWrite.Shared", "Mail.Send.Shared"]));
  await page.keyboard.press("Escape");
  await waitForSyncIdle(page);

  // Its mail stays out of the Inbox tab.
  await expect(row(page, "conv-plain")).toBeVisible();
  await expect(row(page, "support-conv-printer")).toHaveCount(0);
  await tab(page, "Support").click();
  await expect(page.getByTestId("thread-row")).toHaveCount(2);
  await snap(page, testInfo, "shared-tab");

  const mine = fake.state.sent.length;
  await row(page, "support-conv-printer").click();
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "support-conv-printer");
  await expect.poll(async () => (await support.control("message?id=support-1")).isRead, { timeout: 10_000 }).toBe(true);
  // On the web, it's looked for in that mailbox rather than yours.
  await page.keyboard.press("W");
  await expect
    .poll(() => readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => ""))
    .toContain(`https://outlook.cloud.microsoft/mail/${SUPPORT.mail}/deeplink/read/web-support-1?ItemID=web%2Fsupport-1&exvsurl=1`);
  await page.keyboard.press("a");
  await expect(page.getByTestId("compose-from").locator("option:checked")).toContainText(SUPPORT.mail);
  // The mailbox itself isn't someone to answer.
  await expect(page.getByTestId("compose-to")).toHaveValue("ana@fabrikam.io");
  await page.keyboard.type("Step away from the printer.");
  await page.keyboard.press("Control+Enter");
  await closed(page, "composer");
  await expect.poll(() => sentOf(support, "replyAll").length, { timeout: 10_000 }).toBe(1);
  expect(sentOf(support, "replyAll")[0]).toMatchObject({ messageId: "support-1", from: SUPPORT.mail });
  await page.keyboard.press("e");
  await expect.poll(async () => (await support.control("message?id=support-1")).parentFolderId, { timeout: 10_000 }).toBe("AAMkAGI2-archive");

  // A new message from it, and none of all this in your own mailbox.
  await page.keyboard.press("Escape");
  await page.keyboard.press("c");
  await expect(page.getByTestId("compose-from").locator("option:checked")).toContainText("boris@peetmail.test");
  await page.getByTestId("compose-from").selectOption({ label: SUPPORT.mail }) /* its name needs the directory, which nobody allowed */;
  await page.getByTestId("compose-to").fill("olu@contoso.com");
  await page.getByTestId("compose-subject").fill("Your invoice");
  await page.getByTestId("compose-body").fill("Here it is.");
  await page.keyboard.press("Control+Enter");
  await closed(page, "composer");
  await expect.poll(() => sentOf(support, "new").map((s) => s.from), { timeout: 10_000 }).toEqual([SUPPORT.mail]);
  expect(fake.state.sent.slice(mine)).toEqual([]);

  // New mail comes with the next sync; nothing but mail is asked for.
  await support.control("deliver", { subject: "It's out now", from: ["Ana Ruiz", "ana@fabrikam.io"] });
  await syncNow(page, fake);
  await expect(page.getByTestId("thread-row").filter({ hasText: "It's out now" })).toBeVisible({ timeout: 10_000 });
  const asked = fake.state.requests.filter((r) => r.path.startsWith("/v1.0/users/support@"));
  expect(asked.length).toBeGreaterThan(5);
  expect(asked.filter((r) => !/^\/v1\.0\/users\/support@peetmail\.test(\/(mailFolders|messages)(\/.*)?)?$/.test(r.path)).map((r) => r.path)).toEqual([]);
});

test("an address you can't open says so, admin approval too, and nothing is added", async ({ inbox: page, fake }) => {
  const box = await share(fake, { access: "none" });
  fake.state.config.denyScopes = ["Mail.ReadWrite.Shared"];
  await fillForm(page, "support");
  const error = page.getByTestId("shared-error");
  await page.keyboard.press("Enter");
  await expect(error).toContainText("full address");
  await page.getByTestId("shared-address").fill(SUPPORT.mail);
  await page.keyboard.press("Enter");
  await expect(error).toHaveText("Your organisation needs an admin to approve this.", { timeout: 15_000 });
  fake.state.config.denyScopes = [];
  await page.keyboard.press("Enter");
  await expect(error).toContainText(`You can't open ${SUPPORT.mail}`, { timeout: 15_000 });
  // Allowed by now, so the browser isn't needed again, and an admin@ isn't an administrator.
  const signIns = fake.state.authorizations.length;
  await page.getByTestId("shared-address").fill("admin@peetmail.test");
  await page.keyboard.press("Enter");
  await expect(error).toContainText("You can't open admin@peetmail.test");
  await page.getByTestId("shared-address").fill("boris@peetmail.test");
  await page.keyboard.press("Enter");
  await expect(error).toContainText("already in PeetMail");
  await expect(page.getByTestId("account-row")).toHaveCount(1);
  box.access = "full";
  await page.getByTestId("shared-address").fill(SUPPORT.mail);
  await page.keyboard.press("Enter");
  await expect(account(page)).toBeVisible({ timeout: 15_000 });
  expect(fake.state.authorizations).toHaveLength(signIns);
});

test("without permission to send as it, the message is handed back rather than sent from you", async ({ inbox: page, fake }) => {
  const box = await share(fake, { sendAs: false });
  await addSupport(page);
  await row(page, "support-conv-invoice").click();
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "support-conv-invoice");
  await page.keyboard.press("r");
  await expect(page.getByTestId("compose-body")).toBeFocused();
  await page.keyboard.type("On its way.");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByTestId("outbox-failed")).toHaveText("1 failed", { timeout: 15_000 });
  await expect(page.getByTestId("outbox-failed")).toHaveAttribute("title", /right to send mail/);
  expect(sentOf(box.fake, "reply")).toEqual([]);
  expect(sentOf(fake, "reply")).toEqual([]);
});

test("access that's taken away shows as that mailbox's trouble, and your own mail goes on", async ({ inbox: page, fake }) => {
  const box = await share(fake);
  await addSupport(page);
  box.access = "none";
  await fake.control("deliver", { subject: "Still arriving" });
  await page.keyboard.press("Control+r");
  const status = page.getByTestId("sync-status");
  await expect(status).toHaveAttribute("data-state", "error", { timeout: 15_000 });
  await expect(status).toHaveAttribute("title", /support@peetmail\.test: you can't open this shared mailbox any more/);
  await tab(page, "Inbox").first().click();
  await expect(page.getByTestId("thread-row").filter({ hasText: "Still arriving" })).toBeVisible();
  // Someone who shared just their inbox with you is fine: it syncs, the rest is left out. (Opening
  // its messages isn't tested: nobody has seen what Graph allows then.)
  box.access = "inbox";
  await box.fake.control("deliver", { subject: "Just the inbox", from: ["Ana Ruiz", "ana@fabrikam.io"] });
  await syncNow(page, fake);
  await tab(page, "Support").click();
  await expect(page.getByTestId("thread-row").filter({ hasText: "Just the inbox" })).toBeVisible();

  // Signing in again keeps the permission, also when the old sign-in is no use any more.
  fake.state.refreshTokens.clear();
  await openSettings(page, "accounts");
  const signIns = fake.state.authorizations.length;
  await account(page, "boris@peetmail.test").getByTestId("account-reconnect").click();
  await expect.poll(() => fake.state.authorizations.length, { timeout: 15_000 }).toBe(signIns + 1);
  expect(fake.state.authorizations.at(-1)!.scope.split(" ")).toEqual(expect.arrayContaining(["Mail.ReadWrite", "Mail.ReadWrite.Shared", "Mail.Send.Shared"]));
});

test("its new mail is announced only once you ask for it", async ({ inbox: page, app, fake }) => {
  const box = await share(fake);
  await addSupport(page);
  await box.fake.control("deliver", { subject: "Quiet", from: ["Ana Ruiz", "ana@fabrikam.io"] });
  await fake.control("deliver", { subject: "Loud", from: ["Priya Nair", "priya@fabrikam.io"] });
  await syncNow(page, fake);
  await expect.poll(async () => (await toasts(app)).map((t) => t.title)).toEqual(["Priya Nair"]);
  await openSettings(page, "notifications");
  const notify = page.locator(`[data-testid=notify-shared][data-email="${SUPPORT.mail}"]`);
  await expect(notify).not.toBeChecked();
  await notify.check();
  await expect.poll(() => page.evaluate(async () => (await (window as any).__TAURI_INTERNALS__.invoke("bootstrap")).accounts.at(-1).notify)).toBe(true);
  await page.keyboard.press("Escape");
  await box.fake.control("deliver", { subject: "Asked for", from: ["Olu Bello", "olu@contoso.com"] });
  await syncNow(page, fake);
  await expect.poll(async () => (await toasts(app)).map((t) => t.title)).toEqual(["Priya Nair", "Olu Bello"]);
});

test("it has no calendar or out-of-office replies, and removing it takes its mail and tab, not what's in it", async ({ inbox: page, fake }) => {
  const box = await share(fake);
  await addSupport(page);
  // Snoozed by you, for everyone: it's back in the inbox when you leave.
  const invoice = async () => (await box.fake.control("message?id=support-2")).parentFolderId;
  await row(page, "support-conv-invoice").click();
  await page.keyboard.press("h");
  await page.locator("[data-testid=snooze-preset][data-id=tomorrow]").click();
  await expect.poll(invoice, { timeout: 10_000 }).not.toBe("AAMkAGI2-inbox");
  await page.keyboard.press("Control+,");
  await showSettingsPage(page, "away");
  await expect(page.getByTestId("settings")).toContainText("boris@peetmail.test");
  await expect(page.getByTestId("settings")).not.toContainText(SUPPORT.mail);
  await showSettingsPage(page, "mail");
  await expect(page.getByTestId("people-access")).toHaveCount(1);
  await showSettingsPage(page, "accounts");
  await waitForQuiet(fake);
  const [mine, theirs] = [fake.state.sent.length, box.fake.state.sent.length];
  await account(page).getByTestId("account-signout").click();
  await expect(account(page)).toHaveCount(0, { timeout: 30_000 });
  expect(await invoice()).toBe("AAMkAGI2-inbox");
  await page.keyboard.press("Escape");
  await expect(tab(page, "Support")).toHaveCount(0);
  await expect(row(page, "conv-plain")).toBeVisible();
  await page.keyboard.press("/");
  await page.keyboard.type("invoice subject:where");
  await expect(row(page, "support-conv-invoice")).toHaveCount(0);
  // Only the snoozed message was touched: moved back, and unread so somebody sees it.
  expect(fake.state.sent.slice(mine)).toEqual([]);
  expect(box.fake.state.sent.slice(theirs)).toEqual([expect.objectContaining({ kind: "move", messageId: "support-2" }), expect.objectContaining({ kind: "patch", messageId: "support-2" })]);
  expect((await box.fake.control("message?id=support-2")).isRead).toBe(false);
});
