import { describe, expect, test } from "vitest";
import type { CalendarEvent } from "./api";
import { busyAt, hoursShown, names, nextFree, ownBusy, withoutMeeting, type Busy, type BusyStatus } from "./freeTimes";

// Monday 4 January 2027.
const at = (day: number, h: number, m = 0) => new Date(2027, 0, day, h, m).getTime();
const busy = (start: number, end: number, status: BusyStatus = "busy"): Busy => ({ start, end, status });
const HOUR = 3_600_000;
const until = at(18, 0);

describe("busyAt", () => {
  test("only what overlaps counts, and the worst of it", () => {
    const day = [busy(at(4, 9), at(4, 10)), busy(at(4, 11), at(4, 13), "tentative"), busy(at(4, 12), at(4, 13), "oof")];
    expect(busyAt(day, at(4, 10), at(4, 11))).toBeNull(); // touches both, overlaps neither
    expect(busyAt(day, at(4, 11), at(4, 12))?.status).toBe("tentative");
    expect(busyAt(day, at(4, 11), at(4, 13))?.status).toBe("oof");
    expect(busyAt([], at(4, 11), at(4, 13))).toBeNull();
  });
});

describe("ownBusy", () => {
  const e = (over: Partial<CalendarEvent>) => ownBusy({ isCancelled: false, showAs: "busy", response: "accepted", isOrganizer: false, ...over } as CalendarEvent, { start: new Date(at(4, 9)), end: new Date(at(4, 10)) })?.status ?? null;
  test("what you've declined or marked free leaves you free; what you haven't answered may not", () => {
    expect(e({})).toBe("busy");
    expect(e({ showAs: null })).toBe("busy");
    expect(e({ showAs: "oof" })).toBe("oof");
    expect(e({ response: "notResponded" })).toBe("tentative");
    expect(e({ response: "declined" })).toBeNull();
    expect(e({ isCancelled: true })).toBeNull();
    expect(e({ showAs: "free" })).toBeNull();
    expect(e({ showAs: "workingElsewhere" })).toBeNull();
  });
});

describe("withoutMeeting", () => {
  test("Outlook's own entry for it goes, once: another meeting at that time stays", () => {
    const it = busy(at(4, 10), at(4, 11));
    expect(withoutMeeting([it, busy(at(4, 14), at(4, 15))], it.start, it.end, false)).toEqual([busy(at(4, 14), at(4, 15))]);
    expect(withoutMeeting([it, { ...it }], it.start, it.end, false)).toEqual([it]);
  });
  test("it's cut out of a stretch Google joined together", () => {
    expect(withoutMeeting([busy(at(4, 9), at(4, 12))], at(4, 10), at(4, 11), true)).toEqual([busy(at(4, 9), at(4, 10)), busy(at(4, 11), at(4, 12))]);
    expect(withoutMeeting([busy(at(4, 10), at(4, 12))], at(4, 10), at(4, 11), true)).toEqual([busy(at(4, 11), at(4, 12))]);
  });
  test("someone who doesn't have it is as busy as before", () => {
    const theirs = [busy(at(4, 10, 30), at(4, 11))];
    expect(withoutMeeting(theirs, at(4, 10), at(4, 11), true)).toBe(theirs);
  });
  test("an absence, or another meeting around it in Outlook, is not the meeting", () => {
    const away = [busy(at(4, 0), at(9, 0), "oof")];
    for (const joined of [true, false]) expect(withoutMeeting(away, at(4, 10), at(4, 11), joined)).toBe(away);
    const workshop = [busy(at(4, 9), at(4, 12))];
    expect(withoutMeeting(workshop, at(4, 10), at(4, 11), false)).toBe(workshop);
    // Away for just that hour, and in the meeting: the meeting is what goes.
    const both = [busy(at(4, 10), at(4, 11), "oof"), busy(at(4, 10), at(4, 11))];
    expect(withoutMeeting(both, at(4, 10), at(4, 11), false)).toEqual([both[0]]);
  });
});

describe("nextFree", () => {
  test("the next times nobody's busy, one after the other", () => {
    const priya = [busy(at(4, 9), at(4, 10, 15))];
    const sam = [busy(at(4, 11, 30), at(4, 16), "tentative")];
    // 10:15 isn't on the half hour; 10:30 to 11:30 is free for both; then nothing until 4.
    expect(nextFree([priya, sam], at(4, 8), HOUR, until, 3)).toEqual([at(4, 10, 30), at(4, 16), at(5, 9)]);
  });
  test("always later than the time chosen, though that's free too", () => {
    expect(nextFree([], at(4, 9), HOUR / 2, until, 2)).toEqual([at(4, 9, 30), at(4, 10)]);
    expect(nextFree([], at(4, 9, 10), HOUR / 2, until, 1)).toEqual([at(4, 9, 30)]);
  });
  test("in working hours, over the weekend to Monday", () => {
    expect(nextFree([], at(8, 16, 30), HOUR, until, 1)).toEqual([at(11, 9)]);
    expect(nextFree([], at(4, 15, 30), HOUR, until, 2)).toEqual([at(4, 16), at(5, 9)]);
  });
  test("none, when there are none", () => {
    expect(nextFree([[busy(at(4, 0), until)]], at(4, 9), HOUR, until, 3)).toEqual([]);
    expect(nextFree([], at(4, 9), 9 * HOUR, until, 3)).toEqual([]);
  });
});

test("the day shown stretches to a meeting early or late, or over midnight", () => {
  const d = (h: number, m = 0, day = 4) => new Date(at(day, h, m));
  expect(hoursShown(d(10), d(11))).toEqual({ from: 8, to: 18 });
  expect(hoursShown(d(6, 30), d(7))).toEqual({ from: 6, to: 18 });
  expect(hoursShown(d(19), d(20, 15))).toEqual({ from: 8, to: 21 });
  expect(hoursShown(d(23), d(1, 0, 5))).toEqual({ from: 8, to: 24 });
});

test("names", () => {
  expect(names(["Priya"])).toBe("Priya");
  expect(names(["Priya", "Sam"])).toBe("Priya and Sam");
  expect(names(["Priya", "Sam", "Olu"])).toBe("Priya, Sam and Olu");
  expect(names(["Priya", "Sam", "Olu", "Ana"])).toBe("Priya, Sam and 2 others");
});
