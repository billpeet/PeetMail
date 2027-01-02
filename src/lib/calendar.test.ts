import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const server = vi.hoisted(() => ({ asked: [] as string[], fail: false, events: [] as unknown[] }));
vi.mock("./api", () => ({
  api: {
    listEvents: () => Promise.resolve(server.events),
    fetchEvents: async (from: string) => {
      server.asked.push(from);
      if (server.fail) return ["boris@example.com"];
      server.events = [{ id: 1, accountId: 1, shown: true }];
      return [];
    },
  },
}));
vi.mock("./accounts.svelte", () => ({ visibility: { isHidden: () => false } }));

const { calendar, period, startOfDay, startOfWeek, addDays } = await import("./calendar.svelte");

const today = startOfDay(new Date());
const tomorrow = addDays(today, 1);
/** Just after midnight, the next day. */
const nextMorning = new Date(tomorrow.getTime() + 5 * 60_000);
// Each test starts on today; rolling back keeps the store's own "today" in step.
beforeEach(() => {
  calendar.rollover(new Date());
  calendar.focus = null;
  calendar.day = today;
  calendar.show(today, "week");
});

describe("a new day", () => {
  it("moves the day view from what was today to the new today", () => {
    calendar.rollover(nextMorning);
    expect(calendar.day).toEqual(tomorrow);
  });

  it("leaves a day view you'd moved to another date where it is", () => {
    const friday = addDays(today, 4);
    calendar.day = friday;
    calendar.rollover(nextMorning);
    expect(calendar.day).toEqual(friday);
  });

  it("does nothing until the date actually changes", () => {
    calendar.rollover(new Date(today.getTime() + 23 * 3_600_000));
    expect(calendar.day).toEqual(today);
  });

  it("moves the week view on when the new day starts a new week", () => {
    const lastDayOfWeek = addDays(startOfWeek(today, calendar.weekStartsOn), 6);
    // Pretend it's the week's last day, then roll into the next week.
    calendar.rollover(new Date(lastDayOfWeek.getTime() + 12 * 3_600_000));
    calendar.show(lastDayOfWeek);
    calendar.rollover(new Date(addDays(lastDayOfWeek, 1).getTime() + 60_000));
    expect(calendar.period.start).toEqual(startOfWeek(addDays(lastDayOfWeek, 1), calendar.weekStartsOn));
  });

  it("after the PC's time zone changes, the week on screen is this week in the new zone", () => {
    // Put back by name: unsetting TZ doesn't make Node look the zone up again.
    const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    try {
      process.env.TZ = "Pacific/Auckland";
      calendar.rollover(new Date());
      calendar.show(calendar.todayStart);
      process.env.TZ = "America/Los_Angeles";
      calendar.rollover(new Date());
      expect(calendar.isNow).toBe(true);
      expect(calendar.period.start).toEqual(startOfWeek(new Date(), calendar.weekStartsOn));
    } finally {
      process.env.TZ = zone;
    }
  });

  it("with an invite open, the day view stays on the meeting; closing it goes to the new today", async () => {
    const meetingDay = addDays(today, 3);
    await calendar.showInContext({ remoteId: "m", response: null, isAllDay: false, startAt: new Date(meetingDay.getTime() + 10 * 3_600_000).toISOString(), endAt: new Date(meetingDay.getTime() + 11 * 3_600_000).toISOString() } as never);
    calendar.rollover(nextMorning);
    expect(calendar.day).toEqual(meetingDay);
    await calendar.clearContext();
    expect(calendar.day).toEqual(tomorrow);
  });
});

describe("days outside the synced calendar", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    Object.assign(server, { asked: [], fail: false, events: [] });
    calendar.dayBeyond = { loading: false, failed: [] };
  });
  afterEach(() => void vi.useRealTimers());

  it("are fetched when shown, and near ones aren't", async () => {
    await calendar.goToDay(addDays(today, 60));
    await vi.runAllTimersAsync();
    expect(server.asked).toEqual([]);
    await calendar.goToDay(addDays(today, 200));
    expect(calendar.dayEvents).toEqual([]);
    await vi.runAllTimersAsync();
    expect(server.asked).toEqual([addDays(today, 200).toISOString()]);
    expect(calendar.dayEvents).toHaveLength(1);
    await calendar.goToDay(addDays(today, -40));
    await vi.runAllTimersAsync();
    expect(server.asked).toHaveLength(2);
  });

  it("that are only passed through aren't asked about", async () => {
    await calendar.goToDay(addDays(today, 200));
    await calendar.goToDay(addDays(today, 201));
    await vi.runAllTimersAsync();
    expect(server.asked).toEqual([addDays(today, 201).toISOString()]);
  });

  it("say so when they couldn't be fetched, until another day shows", async () => {
    server.fail = true;
    await calendar.goToDay(addDays(today, 200));
    await vi.runAllTimersAsync();
    expect(calendar.dayBeyond.failed).toEqual(["boris@example.com"]);
    await calendar.goToDay(today);
    expect(calendar.dayBeyond.failed).toEqual([]);
  });
});

describe("a day, a week or a month", () => {
  const d = (m: number, day: number) => new Date(2027, m - 1, day);

  it("a month shows whole weeks, as many as it takes", () => {
    expect(period("month", d(5, 20), 1)).toEqual({ start: d(5, 1), end: d(6, 1), from: d(4, 26), to: d(6, 7) }); // six
    expect(period("month", d(2, 28), 1)).toEqual({ start: d(2, 1), end: d(3, 1), from: d(2, 1), to: d(3, 1) }); // four
    expect(period("month", d(2, 28), 0)).toMatchObject({ from: d(1, 31), to: d(3, 7) });
  });

  it("goes by what's showing, also from the last days of a month", async () => {
    await calendar.show(d(1, 31), "month");
    await calendar.shift(1);
    expect(calendar.period.start).toEqual(d(2, 1));
    await calendar.shift(-1);
    await calendar.shift(-1);
    expect(calendar.period.start).toEqual(new Date(2026, 11, 1));
    await calendar.show(d(3, 31), "day");
    await calendar.shift(1);
    expect(calendar.period.start).toEqual(d(4, 1));
  });

  it("keeps today in sight when it's there, else where you were", async () => {
    await calendar.show(today, "month");
    await calendar.setSpan("day");
    expect(calendar.period.start).toEqual(today);
    expect(calendar.isNow).toBe(true);
    const far = new Date(today.getFullYear() + 2, 7, 15);
    await calendar.show(far, "month");
    await calendar.setSpan("week");
    expect(calendar.period.start).toEqual(startOfWeek(new Date(far.getFullYear(), 7, 1), calendar.weekStartsOn));
    expect(calendar.isNow).toBe(false);
    await calendar.goToNow();
    expect(calendar.isNow).toBe(true);
  });

  it("leaves out calendars that are turned off", async () => {
    server.events = [{ id: 1, accountId: 1, shown: true }, { id: 2, accountId: 1, shown: false }];
    await calendar.show(today);
    expect(calendar.events.map((e) => e.id)).toEqual([1]);
  });
});
