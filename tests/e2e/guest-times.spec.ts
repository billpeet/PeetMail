// A meeting from a conversation (E), and when its people are free.
import type { Page } from "@playwright/test";
import { closed, expect, openSettings, row, selectWithKeys, showCalendarPane, showSettingsPage, snap, syncNow, test, waitForSyncIdle } from "./fixtures";
import { GMAIL_ACCOUNT, GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET } from "../harness/fake-gmail.ts";

type Fake = Parameters<Parameters<typeof test>[2]>[0]["fake"];

const PRIYA = "priya@fabrikam.io";
const SAM = "sam.carter@contoso.com";
const ANA = "ana@elsewhere.example";

const pad = (n: number) => String(n).padStart(2, "0");
const dateOf = (d: Date) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
/** A Wednesday some weeks away: a working day with nothing of your own. */
function wednesday() {
  const d = new Date();
  d.setDate(d.getDate() + 42);
  while (d.getDay() !== 3) d.setDate(d.getDate() + 1);
  return d;
}
const at = (d: Date, h: number, m = 0) => new Date(d.getFullYear(), d.getMonth(), d.getDate(), h, m).toISOString();

const summary = (page: Page) => page.getByTestId("guest-times-summary");
const state = (page: Page, address: string) => page.locator(`[data-testid=guest-times-state][data-address="${address}"]`);
async function setTime(page: Page, d: Date, start: string, end: string) {
  await page.getByTestId("editor-start-date").fill(dateOf(d));
  await page.getByTestId("editor-start-time").fill(start);
  await page.getByTestId("editor-end-date").fill(dateOf(d));
  await page.getByTestId("editor-end-time").fill(end);
}

/** A message from Priya to you and Sam, with Ana in Cc. */
async function conversation(page: Page, fake: Fake) {
  const { ids } = await fake.control("deliver", { subject: "RE: Roof repairs", from: ["Priya Nair", PRIYA], to: [["Boris Dragon", "boris@peetmail.test"], ["Sam Carter", SAM]], cc: [["Ana Ruiz", ANA]] });
  await syncNow(page, fake);
  // The sync is over a moment before the list has it, above what was at the top.
  await expect(row(page, `conv-${ids[0]}`)).toBeVisible();
  return `conv-${ids[0]}`;
}

test("E makes a meeting with a conversation's people, and shows who's free and when everyone is", async ({ inbox: page, fake }, testInfo) => {
  const day = wednesday();
  fake.state.config.schedules = {
    [PRIYA]: [{ start: at(day, 9), end: at(day, 10, 30) }, { start: at(day, 14), end: at(day, 15), status: "free" }],
    [SAM]: [{ start: at(day, 11, 30), end: at(day, 16), status: "tentative" }],
  };
  const id = await conversation(page, fake);
  await selectWithKeys(page, id);
  await page.keyboard.press("E");
  await expect(page.getByTestId("event-editor")).toBeVisible();
  await expect(page.getByTestId("editor-title")).toHaveValue("Roof repairs");
  await expect(page.getByTestId("editor-attendee")).toHaveCount(3);
  await expect(page.locator(`[data-testid=editor-attendee][data-address="${ANA}"]`)).toContainText("optional");
  await expect(page.getByTestId("editor-start-date")).toBeFocused();
  // Nothing of yours is in it yet, so Esc just closes it.
  await page.keyboard.press("Escape");
  await closed(page, "event-editor");
  expect(fake.state.sent.filter((s: any) => s.kind === "create-event")).toEqual([]);

  // The same with the conversation open, from its menu.
  await row(page, id).click();
  await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", id);
  await page.getByTestId("reader-more").click();
  await page.getByTestId("reader-meeting").click();
  await setTime(page, day, "10:00", "11:00");
  await expect(summary(page)).toHaveText("Priya Nair isn't free then", { timeout: 10_000 });
  await expect(state(page, PRIYA)).toHaveText("Busy");
  await expect(state(page, SAM)).toHaveText("Free");
  await expect(state(page, ANA), "someone who can't be seen isn't free").toHaveText("Can't tell");
  await expect(page.getByTestId("guest-times-note")).toContainText("Ana Ruiz");
  await expect(page.locator(`[data-testid=guest-times-day][data-address="${PRIYA}"] [data-testid=guest-times-busy]`)).toHaveCount(1);
  await snap(page, testInfo, "guest-times");

  // 10:30 to 11:30 suits all; the time after that is when Sam's day is over.
  await expect(page.getByTestId("guest-times-free").nth(0)).toHaveAttribute("data-start", at(day, 10, 30));
  await expect(page.getByTestId("guest-times-free").nth(1)).toHaveAttribute("data-start", at(day, 16));
  await page.getByTestId("editor-title").click();
  await page.keyboard.press("Control+Shift+F");
  await expect(page.getByTestId("editor-start-time")).toHaveValue("10:30");
  await expect(page.getByTestId("editor-end-time")).toHaveValue("11:30");
  await expect(summary(page)).toHaveText("Everyone PeetMail can see is free then");
  await page.keyboard.press("Control+Shift+F");
  await expect(page.getByTestId("editor-start-time")).toHaveValue("16:00");
  // A click in the day puts it there.
  const box = (await page.locator(`[data-testid=guest-times-day][data-address=""]`).boundingBox())!;
  await page.mouse.click(box.x + (box.width * 2.55) / 10, box.y + box.height / 2); // 8 to 18: 10:33
  await expect(page.getByTestId("editor-start-time")).toHaveValue("10:30");

  // The time is worth asking about.
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("editor-discard")).toBeVisible();

  await page.keyboard.press("Control+Enter");
  await closed(page, "event-editor");
  await expect.poll(() => fake.state.sent.filter((s: any) => s.kind === "create-event").length, { timeout: 10_000 }).toBe(1);
  const made: any = fake.state.sent.find((s: any) => s.kind === "create-event");
  const body = made.body ?? made;
  expect(body.subject).toBe("Roof repairs");
  expect(body.start.dateTime).toBe(at(day, 10, 30).slice(0, 19));
  expect(body.attendees.map((a: any) => [a.emailAddress.address, a.type])).toEqual([[PRIYA, "required"], [SAM, "required"], [ANA, "optional"]]);
});

test("your own calendar counts, and a meeting isn't in its own way", async ({ inbox: page, fake }) => {
  const today = new Date();
  fake.state.config.schedules = { [PRIYA]: [] };
  // One is around now, whenever that is; the other's on Wednesdays at 2.
  for (const id of ["evt-helpdesk", "evt-sync-2"]) await fake.control("event-remove", { id });
  await syncNow(page, fake);
  await showCalendarPane(page);
  const edit = async () => {
    const lunch = page.locator(`[data-testid=cal-event][data-remote-id="evt-lunch"]`);
    await lunch.scrollIntoViewIfNeeded();
    await lunch.click();
    await expect(page.getByTestId("event-details")).toBeVisible();
    await page.keyboard.press("e");
    await expect(page.getByTestId("editor-loading")).toHaveCount(0);
  };
  await edit();
  await expect(page.getByTestId("guest-times"), "nobody to look up").toHaveCount(0);
  await page.getByTestId("editor-attendee-input").fill(PRIYA);
  // Enter before she's suggested would add the bare address, without her name.
  await expect(page.getByTestId("editor-attendee-suggestions")).toContainText("Priya Nair");
  await page.keyboard.press("Enter");
  await expect(summary(page)).toHaveText("Everyone's free then", { timeout: 10_000 });
  // 1:1 Priya, at 3.
  await setTime(page, today, "15:00", "15:15");
  await expect(summary(page)).toHaveText("You aren't free then");
  await setTime(page, today, "13:00", "14:00");
  await page.keyboard.press("Control+Enter");
  await closed(page, "event-editor");
  await expect.poll(() => fake.state.sent.filter((s: any) => s.kind === "update-event").length, { timeout: 10_000 }).toBe(1);

  // It's in Priya's calendar now, and so is something after it.
  fake.state.config.schedules = { [PRIYA]: [{ start: at(today, 13), end: at(today, 14) }, { start: at(today, 14, 15), end: at(today, 14, 45) }] };
  await edit();
  await expect(summary(page)).toHaveText("Everyone's free then", { timeout: 10_000 });
  await setTime(page, today, "13:30", "14:30");
  await expect(state(page, PRIYA)).toHaveText("Busy");
  await expect(summary(page)).toHaveText("Priya Nair isn't free then");
});

test("when calendars can't be asked, it says so, and nobody looks free", async ({ inbox: page, fake }) => {
  const day = wednesday();
  fake.state.config.failSchedule = true;
  const id = await conversation(page, fake);
  await selectWithKeys(page, id);
  await page.keyboard.press("E");
  await setTime(page, day, "10:00", "11:00");
  await expect(page.getByTestId("guest-times-note")).toContainText("couldn't ask", { timeout: 20_000 });
  await expect(state(page, PRIYA)).toHaveText("Can't tell");
  await expect(page.getByTestId("guest-times-free")).toHaveCount(0);
  fake.state.config.failSchedule = false;
  fake.state.config.schedules = { [PRIYA]: [], [SAM]: [] };
  await page.getByTestId("guest-times-retry").click();
  await expect(state(page, PRIYA)).toHaveText("Free", { timeout: 10_000 });
});

test("a personal Outlook account says it can't see when others are free", async ({ inbox: page, fake }) => {
  fake.state.config.personal = true;
  await selectWithKeys(page, await conversation(page, fake));
  await page.keyboard.press("E");
  await expect(page.getByTestId("guest-times-note")).toContainText("personal Outlook account", { timeout: 10_000 });
  await expect(state(page, PRIYA)).toHaveText("Can't tell");
});

test.describe("on a phone", () => {
  test.use({ phone: true });
  test("the menu under a conversation makes a meeting", async ({ inbox: page, fake }, testInfo) => {
    fake.state.config.schedules = { [PRIYA]: [] };
    await row(page, await conversation(page, fake)).click();
    await page.getByTestId("reader-more").click();
    await page.getByTestId("reader-meeting").click();
    await expect(page.getByTestId("editor-title")).toHaveValue("Roof repairs");
    await setTime(page, wednesday(), "10:00", "11:00");
    await expect(state(page, PRIYA)).toHaveText("Free", { timeout: 10_000 });
    await snap(page, testInfo, "phone-guest-times");
  });
});

test.describe("Google", () => {
  test.use({ withGmail: true });
  test("asks for its permission the first time; one left unticked is asked for again", async ({ inbox: page, gmail }) => {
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

    await selectWithKeys(page, "g-thread-trip");
    await page.keyboard.press("E");
    const guest = (await page.getByTestId("editor-attendee").first().getAttribute("data-address"))!;
    const day = wednesday();
    gmail.state.config.freeBusy = { [guest]: [{ start: at(day, 10), end: at(day, 11) }] };
    await setTime(page, day, "10:00", "10:30");
    await expect(page.getByTestId("guest-times-permission")).toBeVisible({ timeout: 10_000 });
    expect(gmail.state.requests.filter((r) => r.path.endsWith("/freeBusy"))).toEqual([]);
    gmail.state.config.unticked = ["calendar.events.freebusy"];
    await page.getByTestId("guest-times-allow").click();
    await expect.poll(() => gmail.state.requests.filter((r) => r.path.endsWith("/freeBusy")).length, { timeout: 15_000 }).toBe(1);
    await expect(page.getByTestId("guest-times-allow")).toBeVisible();
    gmail.state.config.unticked = [];
    await page.getByTestId("guest-times-allow").click();
    await expect(state(page, guest.toLowerCase())).toHaveText("Busy", { timeout: 15_000 });
    expect(gmail.state.scopes.map((s) => s.split("/").pop())).toEqual(expect.arrayContaining(["gmail.modify", "calendar.events", "calendar.events.freebusy"]));
  });
});
