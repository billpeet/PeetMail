import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { test, expect, openSettings, snap, syncNow } from "./fixtures";

// Meeting reminders (src-tauri/src/reminders.rs). The check runs every 5 seconds.

type App = Parameters<Parameters<typeof test>[2]>[0]["app"];
type Toast = { title: string; body: string; join?: boolean };

async function toasts(app: App): Promise<Toast[]> {
  const raw = await readFile(join(app.dataDir, "notifications.jsonl"), "utf8").catch(() => "");
  return raw.split("\n").filter(Boolean).map((l) => JSON.parse(l));
}

/** Long enough for a reminder that's due to have shown. */
const settle = (page: Page) => page.waitForTimeout(7000);

const inMinutes = (n: number) => new Date(Date.now() + n * 60_000).toISOString();
const soon = () => ({ start: inMinutes(10), end: inMinutes(40) });

const act = (page: Page, actionId: string, extra: Record<string, unknown>) =>
  page.evaluate((action) => (window as any).__TAURI_INTERNALS__.invoke("debug_notification_action", { action }), {
    actionId, inputValue: null, notification: { id: 1, title: "Budget review", extra },
  });

test("a meeting's reminder shows once, opens the meeting, and joins it", async ({ inbox: page, app, fake }) => {
  await fake.control("event", { id: "evt-soon", subject: "Budget review", ...soon(), location: "Room 4", reminder: 15, join: true });
  await fake.control("event", { id: "evt-later", subject: "Not yet", start: inMinutes(30), end: inMinutes(60), reminder: 15 });
  await fake.control("event", { id: "evt-none", subject: "No reminder", ...soon() });
  await fake.control("event", { id: "evt-declined", subject: "Declined", ...soon(), reminder: 15, response: "declined", organizer: ["Sam Carter", "sam.carter@contoso.com"] });
  await syncNow(page, fake);
  await expect.poll(() => toasts(app), { timeout: 15_000 }).toHaveLength(1);
  // The time is written the way the app writes it, "2:00 PM" or "14:00".
  const hour12 = await page.evaluate(() => new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions().hour12);
  const time = hour12 ? "\\d{1,2}:\\d\\d [ap]m" : "\\d\\d:\\d\\d";
  const [toast] = await toasts(app);
  expect(toast).toEqual({ title: "Budget review", body: expect.stringMatching(new RegExp(`^In (9|10) minutes, ${time}(–${time})?\nRoom 4$`)), join: true });
  await settle(page);
  expect(await toasts(app)).toHaveLength(1);

  // Clicked while writing: the meeting shows over the message, which stays.
  await page.keyboard.press("c");
  await page.getByTestId("compose-subject").fill("Half written");
  await act(page, "tap", { accountId: 1, eventId: "evt-soon" });
  await expect(page.getByTestId("event-title")).toHaveText("Budget review");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("event-details")).toHaveCount(0);
  await expect(page.getByTestId("compose-subject")).toHaveValue("Half written");

  await act(page, "join", { accountId: 1, eventId: "evt-soon" });
  await expect.poll(() => readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => "")).toBe("https://teams.microsoft.com/l/meetup-join/evt-soon\n");
  await expect(page.getByTestId("event-details")).toHaveCount(0);
});

test("an occurrence reminds as its series does, and again when it moves", async ({ inbox: page, app, fake }) => {
  const recurrence = { pattern: { type: "daily", interval: 1 }, range: { type: "noEnd", startDate: "2026-01-05" } };
  await fake.control("event", { id: "evt-series", subject: "Daily catch-up", start: inMinutes(-1430), end: inMinutes(-1400), reminder: 15, recurrence });
  await fake.control("event", { id: "evt-occ", ...soon(), seriesMasterId: "evt-series" });
  await syncNow(page, fake);
  await expect.poll(async () => (await toasts(app)).map((t) => t.title), { timeout: 15_000 }).toEqual(["Daily catch-up"]);

  await fake.control("event", { id: "evt-occ", start: inMinutes(5), end: inMinutes(35), seriesMasterId: "evt-series" });
  await syncNow(page, fake);
  await expect.poll(async () => (await toasts(app)).map((t) => t.body.split(",")[0]), { timeout: 15_000 }).toEqual([expect.stringMatching(/^In (9|10) minutes$/), expect.stringMatching(/^In [45] minutes$/)]);
});

test("reminders can be turned off, apart from new mail", async ({ inbox: page, app, fake }, testInfo) => {
  await openSettings(page, "notifications");
  await page.getByTestId("event-reminders").uncheck();
  await snap(page, testInfo, "settings-event-reminders");
  await page.keyboard.press("Escape");
  await fake.control("event", { id: "evt-soon", subject: "Budget review", ...soon(), reminder: 15 });
  await fake.control("deliver", { from: ["Priya Nair", "priya@fabrikam.io"], subject: "Budget sign-off" });
  await syncNow(page, fake);
  await expect.poll(async () => (await toasts(app)).map((t) => t.title), { timeout: 15_000 }).toEqual(["Priya Nair"]);
  await settle(page);
  expect(await toasts(app)).toHaveLength(1);

  // Back on: the meeting is still ahead, so it's still worth saying.
  await openSettings(page, "notifications");
  await page.getByTestId("event-reminders").check();
  await expect.poll(async () => (await toasts(app)).map((t) => t.title), { timeout: 15_000 }).toEqual(["Priya Nair", "Budget review"]);
});
