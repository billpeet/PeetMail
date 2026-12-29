import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { test, expect, row, snap, syncNow } from "./fixtures";

test.use({ appEnv: { PEETMAIL_LOCAL_LISTS: "1" } });

type Fake = { origin: string; control: (what: string, body?: Record<string, unknown>) => Promise<unknown>; state: { sent: Record<string, unknown>[] } };
const lists = (fake: Fake) => fake.state.sent.filter((s) => s.kind === "list");
const opened = (dataDir: string) => readFile(join(dataDir, "opened.txt"), "utf8").catch(() => "");

async function newsletter(page: Page, fake: Fake, headers: Record<string, string>) {
  await fake.control("deliver", { subject: "This week in tea", conversationId: "conv-tea", from: ["Tea Weekly", "news@tea.example"], headers, body: "<p>Oolong is back.</p>" });
  await syncNow(page, fake as never);
  await row(page, "conv-tea").click();
  await page.keyboard.press("Enter");
}

test("a newsletter offers Unsubscribe, which asks and then leaves with one request", async ({ inbox: page, fake }, testInfo) => {
  await newsletter(page, fake, { "List-Unsubscribe": `<mailto:leave@tea.example>, <${fake.origin}/list/ok?u=1>`, "List-Unsubscribe-Post": "List-Unsubscribe=One-Click" });
  await expect(page.getByTestId("mailing-list")).toContainText("From a mailing list.");
  // The header came with the body, not with a request of its own.
  const own = fake.state.requests.filter((r) => r.query.includes("internetMessageHeaders") && !r.query.includes("body"));
  expect(own).toEqual([]);
  await snap(page, testInfo, "mailing-list");

  await page.keyboard.press("Shift+U");
  const dialog = page.getByTestId("unsubscribe");
  await expect(dialog).toContainText("Unsubscribe from Tea Weekly?");
  await expect(page.getByTestId("unsubscribe-how")).toContainText(new URL(fake.origin).host);
  await snap(page, testInfo, "unsubscribe");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(lists(fake)).toEqual([]);

  await page.getByTestId("mailing-list-unsubscribe").click();
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("Unsubscribed from Tea Weekly");
  expect(lists(fake)).toEqual([{ kind: "list", method: "POST", path: "/list/ok", body: "List-Unsubscribe=One-Click", type: "application/x-www-form-urlencoded", cookie: undefined, authorization: undefined }]);
});

test("a list that turns the request down opens its page, and its redirect isn't followed", async ({ inbox: page, fake, app }) => {
  await newsletter(page, fake, { "List-Unsubscribe": `<${fake.origin}/list/broken>`, "List-Unsubscribe-Post": "List-Unsubscribe=One-Click" });
  await page.keyboard.press("Shift+U");
  await expect(page.getByTestId("unsubscribe")).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("toast")).toContainText("its page is open in your browser");
  expect(await opened(app.dataDir)).toBe(`${fake.origin}/list/broken\n`);
  expect(lists(fake).map((l) => l.path)).toEqual(["/list/broken"]);
});

test("a list with an address gets an email, from the list view too", async ({ inbox: page, fake }, testInfo) => {
  await newsletter(page, fake, { "List-Unsubscribe": "<mailto:leave@tea.example,boss@work.example?subject=remove%20me&body=Token%2042&cc=all@work.example>" });
  await expect(page.getByTestId("mailing-list")).toBeVisible();
  await page.keyboard.press("Escape");
  await page.keyboard.press("Shift+U");
  await expect(page.getByTestId("unsubscribe-how")).toContainText("leave@tea.example");
  // What goes out in your name shows first, and only to the list.
  await expect(page.getByTestId("unsubscribe-email")).toContainText(/remove me\s*Token 42/);
  await snap(page, testInfo, "unsubscribe-email");
  await page.keyboard.press("Enter");
  const mails = () => fake.state.sent.filter((s) => s.kind === "new");
  await expect.poll(() => mails().length, { timeout: 10_000 }).toBe(1);
  expect(mails()[0]).toMatchObject({ subject: "remove me", to: [{ emailAddress: { address: "leave@tea.example" } }], cc: [], bcc: [] });
  expect(mails()[0].to).toHaveLength(1);
  expect(mails()[0].html).toContain("Token 42");
  expect(lists(fake)).toEqual([]);
});

test("a list with only a page opens it", async ({ inbox: page, fake, app }) => {
  await newsletter(page, fake, { "List-Unsubscribe": "<https://tea.example/leave?u=1>" });
  await page.keyboard.press("Shift+U");
  await expect(page.getByTestId("unsubscribe-how")).toContainText("tea.example");
  await page.keyboard.press("Enter");
  await expect.poll(() => opened(app.dataDir)).toBe("https://tea.example/leave?u=1\n");
});

test("ordinary mail offers nothing", async ({ inbox: page }) => {
  await row(page, "conv-plain").click();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("message-body")).toHaveAttribute("data-ready", "true");
  await page.keyboard.press("Shift+U");
  await expect(page.getByTestId("toast")).toContainText("isn't from a mailing list");
  await expect(page.getByTestId("mailing-list")).toHaveCount(0);
  await expect(page.getByTestId("unsubscribe")).toHaveCount(0);
});
