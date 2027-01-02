// The full calendar's day, week and month, searching events, and a Google account's other calendars.
import type { Page } from "@playwright/test";
import { closed, expect, openSettings, row, showSettingsPage, snap, syncNow, test, waitForSyncIdle } from "./fixtures";
import { GMAIL_ACCOUNT, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET } from "../harness/fake-gmail.ts";

const today = () => new Date(new Date().setHours(0, 0, 0, 0));
const at = (days: number, h: number) => {
  const d = today();
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + days, h).toISOString();
};
const view = (page: Page) => page.getByTestId("week-view");

test("D, W and M show a day, a week and a month, and it's remembered", async ({ inbox: page, fake }, testInfo) => {
  for (let i = 0; i < 10; i++) await fake.control("event", { id: `evt-more-${i}`, subject: `Errand ${i}`, start: at(0, 8 + i), end: at(0, 9 + i) });
  await syncNow(page, fake);
  await page.keyboard.press("2");
  await expect(view(page)).toHaveAttribute("data-span", "week");
  await page.keyboard.press("m");
  await expect(page.getByTestId("month-view")).toBeVisible();
  await expect(page.locator('[data-testid=month-day][data-today="true"]')).toHaveCount(1);
  await expect(page.getByTestId("week-today")).toBeDisabled();
  await snap(page, testInfo, "calendar-month");

  // Today has more than fits: "+n more", or its number, opens it.
  await page.getByTestId("month-more").first().click();
  await expect(view(page)).toHaveAttribute("data-span", "day");
  await page.keyboard.press("t");
  await page.keyboard.press("m");
  await page.locator('[data-testid=month-day][data-today="true"]').getByTestId("month-day-number").click();
  await expect(view(page)).toHaveAttribute("data-span", "day");
  await expect(page.getByTestId("week-column")).toHaveCount(1);
  await expect(page.locator('[data-testid=week-event][data-remote-id="evt-lunch"]')).toBeVisible();
  await snap(page, testInfo, "calendar-day");

  await page.keyboard.press("m");
  const now = today();
  await page.keyboard.press("ArrowRight");
  const next = new Date(now.getFullYear(), now.getMonth() + 1, 1);
  await expect(page.locator('[data-testid=month-day][data-other="false"]')).toHaveCount(new Date(next.getFullYear(), next.getMonth() + 1, 0).getDate());
  await expect(page.getByTestId("week-today")).toBeEnabled();
  await page.keyboard.press("t");
  await expect(page.getByTestId("week-today")).toBeDisabled();

  await page.keyboard.press("Escape");
  await expect(view(page)).toHaveCount(0);
  await page.reload();
  await expect(page.getByTestId("thread-row").first()).toBeVisible();
  await page.keyboard.press("2");
  await expect(page.getByTestId("month-view")).toBeVisible();
  await page.keyboard.press("w");
  await expect(page.getByTestId("week-column")).toHaveCount(7);
});

test("/ finds events here and further back on the server, and goes to them", async ({ inbox: page, fake }, testInfo) => {
  await fake.control("event", { id: "evt-roof-old", subject: "Roof inspection", start: at(-400, 10), end: at(-400, 11) });
  await fake.control("event", { id: "evt-roof-soon", subject: "Roof repairs", start: at(9, 10), end: at(9, 11) });
  await syncNow(page, fake);
  await page.keyboard.press("2");
  await page.keyboard.press("/");
  await expect(page.getByTestId("event-search-input")).toBeFocused();
  await page.keyboard.type("roof");
  const results = page.getByTestId("event-result");
  await expect.poll(() => results.evaluateAll((all) => all.map((e) => (e as HTMLElement).dataset.remoteId)), { timeout: 10_000 }).toEqual(["evt-roof-soon", "evt-roof-old"]);
  await expect(page.getByTestId("event-search")).toHaveAttribute("data-looking", "false");
  await snap(page, testInfo, "calendar-search");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("event-title")).toHaveText("Roof inspection");
  // Its keys are for it, not for the box behind.
  await page.keyboard.press("j");
  await expect(page.getByTestId("event-search-input")).toHaveValue("roof");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("event-details")).toHaveCount(0);
  await expect(results, "the search is still there").toHaveCount(2);
  await expect(page.getByTestId("event-search-input")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("event-search")).toHaveCount(0);
  await expect(page.locator('[data-testid=week-event][data-remote-id="evt-roof-old"]')).toBeVisible();

  // A series is there once, however often it happens.
  await page.keyboard.press("/");
  await page.keyboard.type("standup");
  await expect(page.getByTestId("event-search")).toHaveAttribute("data-looking", "false", { timeout: 10_000 });
  expect(await results.count()).toBeLessThanOrEqual(2);
  expect(await results.count()).toBeGreaterThan(0);
});

test("a search that can't ask the server shows what's here, and says so", async ({ inbox: page, fake }) => {
  fake.state.config.failCalendarView = true;
  await page.keyboard.press("2");
  await page.keyboard.press("/");
  await page.keyboard.type("lunch");
  await expect(page.locator('[data-testid=event-result][data-remote-id="evt-lunch"]')).toBeVisible();
  await expect(page.getByTestId("event-search-failed")).toContainText("boris@peetmail.test", { timeout: 15_000 });
});

test.describe("Google calendars", () => {
  test.use({ withGmail: true });
  const FAMILY = "family@group.calendar.google.com";
  const HOLIDAYS = "en.australian#holiday@group.v.calendar.google.com";

  test("once allowed, others show, take new events and changes, and can be turned off", async ({ inbox: page, gmail }, testInfo) => {
    await gmail.control("gcal-add", { calendar: FAMILY, id: "picnic", summary: "Picnic", start: { dateTime: at(0, 12) }, end: { dateTime: at(0, 13) } });
    await gmail.control("gcal-add", { calendar: HOLIDAYS, id: "holiday", summary: "Public holiday", start: { dateTime: at(0, 6) }, end: { dateTime: at(0, 7) } });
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

    await openSettings(page, "calendar");
    await expect(page.getByTestId("google-calendar")).toHaveCount(0);
    await page.getByTestId("google-calendars-allow").click();
    const box = (id: string) => page.locator(`[data-testid=google-calendar][data-calendar="${id}"]`);
    await expect(page.getByTestId("google-calendar")).toHaveCount(3, { timeout: 15_000 });
    // As they are in Google Calendar.
    await expect(box(FAMILY)).toBeChecked();
    await expect(box(HOLIDAYS)).not.toBeChecked();
    await box(HOLIDAYS).check();
    await snap(page, testInfo, "google-calendars");
    await page.keyboard.press("Escape");

    await page.keyboard.press("2");
    await page.keyboard.press("d");
    const event = (calendar: string, id: string) => page.locator(`[data-testid=week-event][data-remote-id="${calendar}/${id}"]`);
    await expect(event(FAMILY, "picnic")).toBeVisible({ timeout: 15_000 });
    await expect(event(HOLIDAYS, "holiday")).toBeVisible({ timeout: 15_000 });

    // Somebody else's: nothing to change.
    await event(HOLIDAYS, "holiday").click();
    await expect(page.getByTestId("event-calendar")).toContainText("Holidays in Australia");
    await expect(page.getByTestId("event-delete")).toHaveCount(0);
    await page.keyboard.press("e");
    await page.keyboard.press("#");
    await expect(page.getByTestId("event-editor")).toHaveCount(0);
    await expect(page.getByTestId("event-delete-confirm")).toHaveCount(0);
    await page.keyboard.press("Escape");

    // The family's: changed there, not in your own.
    await event(FAMILY, "picnic").click();
    await page.keyboard.press("e");
    await expect(page.getByTestId("editor-title")).toHaveValue("Picnic");
    await page.getByTestId("editor-title").fill("Picnic at the lake");
    await page.keyboard.press("Control+Enter");
    await closed(page, "event-editor");
    await expect.poll(() => gmail.state.sent.find((s: any) => s.kind === "update-event"), { timeout: 10_000 }).toMatchObject({ id: "picnic", calendar: FAMILY, body: { summary: "Picnic at the lake" } });

    // A new one goes where you say.
    await page.keyboard.press("C");
    await page.getByTestId("quick-add-input").fill("Swimming today 3pm");
    await expect(page.getByTestId("quick-add-preview")).toBeVisible();
    await page.keyboard.press("Tab");
    await page.getByTestId("editor-calendar").selectOption({ label: `Family · ${GMAIL_ACCOUNT.email}` });
    await expect(page.getByTestId("editor-calendar").locator("option", { hasText: "Holidays" }), "nothing can go in that one").toHaveCount(0);
    await page.keyboard.press("Control+Enter");
    await closed(page, "event-editor");
    await expect.poll(() => gmail.state.sent.find((s: any) => s.kind === "create-event"), { timeout: 10_000 }).toMatchObject({ calendar: FAMILY, body: { summary: "Swimming" } });
    await expect(page.locator(`[data-testid=week-event][data-remote-id^="${FAMILY}/gcal-created"]`)).toBeVisible({ timeout: 10_000 });

    await page.getByTestId("calendar-calendars").click();
    await box(FAMILY).uncheck();
    await page.keyboard.press("Escape");
    await expect(event(FAMILY, "picnic")).toHaveCount(0);
    await expect(event(HOLIDAYS, "holiday")).toBeVisible();
  });
});
