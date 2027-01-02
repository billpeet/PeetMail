import { expect, test } from "vitest";
import { fitWeek, layoutMonth, type Item } from "./monthLayout";

// May 2027 from Monday 26 April.
const from = new Date(2027, 3, 26);
const at = (day: number, h = 0, m = 0) => new Date(2027, 3, 26 + day, h, m);
const timed = (event: string, start: Date, end: Date): Item<string> => ({ event, start, end, allDay: false });
const allDay = (event: string, first: number, days = 1): Item<string> => ({ event, start: at(first), end: at(first + days), allDay: true });
const where = (items: Item<string>[], weeks = 6) => layoutMonth(items, from, weeks).map((w) => w.map((p) => `${p.event}@${p.col}+${p.span}/${p.lane}`));

test("a day's events are under its bars, by time", () => {
  expect(where([timed("late", at(1, 15), at(1, 16)), timed("early", at(1, 9), at(1, 10)), allDay("leave", 0, 3), allDay("bin day", 1)])[0]).toEqual(["leave@0+3/0", "bin day@1+1/1", "early@1+1/2", "late@1+1/3"]);
});

test("one over several weeks is cut at their ends, and says so", () => {
  const weeks = layoutMonth([allDay("trip", 5, 11)], from, 3);
  expect(weeks.map((w) => w.map(({ col, span, before, after }) => ({ col, span, before, after })))).toEqual([
    [{ col: 5, span: 2, before: false, after: true }],
    [{ col: 0, span: 7, before: true, after: true }],
    [{ col: 0, span: 2, before: true, after: false }],
  ]);
});

test("a late night is on the day it starts; a day or more is a bar; midnight isn't the next day", () => {
  expect(where([timed("party", at(4, 21), at(5, 2)), timed("conference", at(0, 9), at(2, 17)), timed("full day", at(3), at(4))])[0]).toEqual(["conference@0+3/0", "full day@3+1/0", "party@4+1/0"]);
});

test("a row is used again once it's free", () => {
  expect(where([allDay("a", 0, 2), allDay("b", 1, 2), allDay("c", 2, 2)])[0]).toEqual(["a@0+2/0", "b@1+2/1", "c@2+2/0"]);
});

test("the days the clocks change are still one day each", () => {
  // Put back by name: unsetting TZ doesn't make Node look the zone up again.
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  try {
    process.env.TZ = "America/New_York";
    const march = new Date(2027, 2, 8); // the clocks change on the 14th
    const day = (n: number) => new Date(2027, 2, 8 + n);
    const [first, second] = layoutMonth([{ event: "x", start: day(6), end: day(8), allDay: true }], march, 2);
    expect([first[0], second[0]].map((p) => [p.col, p.span])).toEqual([[6, 1], [0, 1]]);
    // Nine to nine is a whole day, though 23 hours here.
    const nine = (n: number) => new Date(2027, 2, 8 + n, 9);
    expect(layoutMonth([{ event: "y", start: nine(5), end: nine(6), allDay: false }], march, 1)[0][0]).toMatchObject({ col: 5, span: 2, bar: true });
  } finally {
    process.env.TZ = zone;
  }
});

test("what doesn't fit is counted, on each day it's on", () => {
  const [week] = layoutMonth([allDay("a", 0, 2), allDay("b", 0, 3), timed("c", at(0, 9), at(0, 10)), timed("d", at(6, 9), at(6, 10))], from, 1);
  expect(fitWeek(week, 3)).toEqual({ shown: week, more: [0, 0, 0, 0, 0, 0, 0] });
  const { shown, more } = fitWeek(week, 2);
  expect(shown.map((p) => p.event)).toEqual(["b", "d"]);
  expect(more).toEqual([2, 1, 0, 0, 0, 0, 0]);
});
