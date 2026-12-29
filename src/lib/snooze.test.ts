import { describe, expect, it } from "vitest";
import { remindPresets, snoozePresets } from "./snooze";

const at = (d: number, h = 0, m = 0) => new Date(2026, 9, d, h, m); // October 2026; the 26th is a Monday
const presets = (now: Date) => Object.fromEntries(snoozePresets(now).map((p) => [p.id, p.at]));

describe("snoozePresets", () => {
  it("on a weekday morning offers the full set", () => {
    expect(presets(at(26, 9, 40))).toEqual({
      later: at(26, 12),
      evening: at(26, 18),
      tomorrow: at(27, 8),
      weekend: at(31, 8),
      nextweek: new Date(2026, 10, 2, 8),
    });
  });

  it("drops later today and this evening once the day is nearly over", () => {
    const p = presets(at(28, 17, 10));
    expect(p.later).toBeUndefined();
    expect(p.evening).toBeUndefined();
    expect(p.tomorrow).toEqual(at(29, 8));
  });

  it("on the weekend, the weekend preset is next weekend's Saturday", () => {
    expect(snoozePresets(at(31, 10)).find((p) => p.id === "weekend")).toMatchObject({ label: "Next weekend", at: new Date(2026, 10, 7, 8) });
    expect(presets(new Date(2026, 10, 1, 10)).weekend).toEqual(new Date(2026, 10, 7, 8)); // Sunday
    expect(presets(new Date(2026, 10, 1, 10)).nextweek).toEqual(new Date(2026, 10, 2, 8)); // Sunday -> tomorrow, Monday
    expect(presets(at(30, 10)).weekend).toEqual(at(31, 8)); // Friday -> tomorrow
  });
});

describe("remindPresets", () => {
  const reminders = (now: Date) => remindPresets(now).map((p) => [p.label, p.at]);

  it("offers mornings ahead", () => {
    expect(reminders(at(26, 15))).toEqual([["Tomorrow", at(27, 8)], ["In 3 days", at(29, 8)], ["In a week", new Date(2026, 10, 2, 8)], ["In 2 weeks", new Date(2026, 10, 9, 8)]]);
  });

  it("moves off the weekend, and offers a day once", () => {
    // Wednesday: three days on is a Saturday.
    expect(reminders(at(28, 9))[1]).toEqual(["In 3 days", new Date(2026, 10, 2, 8)]);
    // Friday: tomorrow and three days on are both Monday.
    expect(reminders(at(30, 9)).slice(0, 2)).toEqual([["Monday", new Date(2026, 10, 2, 8)], ["In a week", new Date(2026, 10, 6, 8)]]);
  });
});
