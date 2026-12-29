import { describe, expect, it, vi } from "vitest";

let asked: Promise<unknown> = Promise.resolve();
vi.mock("./api", () => ({ api: { outOfOffice: () => asked, setOutOfOffice: () => Promise.resolve(settings(true)) } }));
const { active, changedInput, describe: say, fromLocalInput, outOfOffice, toLocalInput } = await import("./outOfOffice.svelte");

const now = new Date(2026, 11, 18, 12);
const at = (day: number, hour = 9) => new Date(2026, 11, day, hour).toISOString();
const settings = (on: boolean, start: string | null = null, end: string | null = null) =>
  ({ on, start, end, message: "", externalMessage: null, external: "all" }) as const;

describe("out-of-office replies", () => {
  it("are going out while they're on, between their dates", () => {
    expect(active(settings(true), now)).toBe(true);
    expect(active(settings(true, at(17), at(20)), now)).toBe(true);
    expect(active(settings(true, at(19), at(20)), now)).toBe(false);
    expect(active(settings(true, at(16), at(18)), now)).toBe(false);
    expect(active(settings(false), now)).toBe(false);
    expect(active(null, now)).toBe(false);
  });

  it("say when they start or stop", () => {
    expect(say(settings(false), now)).toBe("Off");
    expect(say(settings(true, at(16), at(18)), now)).toBe("Off");
    expect(say(settings(true), now)).toBe("On until you turn it off");
    expect(say(settings(true, at(17), at(19)), now)).toMatch(/^On until tomorrow, /);
    expect(say(settings(true, at(19), at(20)), now)).toMatch(/^Starts tomorrow, /);
  });

  it("keep their exact time when it's left alone, also in the hour the clocks go back", () => {
    const zone = process.env.TZ;
    process.env.TZ = "Australia/Melbourne";
    try {
      // 2:30 am comes twice that night; this is the second.
      const second = "2027-04-03T16:30:00.000Z";
      expect(toLocalInput(second)).toBe("2027-04-04T02:30");
      expect(changedInput("2027-04-04T02:30", second)).toBe(second);
      expect(changedInput("2027-04-04T09:00", second)).toBe("2027-04-03T23:00:00.000Z");
      expect(changedInput("", second)).toBeNull();
      expect(changedInput("", null)).toBeNull();
    } finally {
      if (zone === undefined) delete process.env.TZ;
      else process.env.TZ = zone;
    }
  });

  it("a check that was under way when you saved doesn't bring back what was there before", async () => {
    let answer = (_: unknown) => {};
    asked = new Promise((r) => (answer = r));
    const checking = outOfOffice.check([1]);
    await outOfOffice.save(1, {} as never);
    expect(outOfOffice.accounts[1].settings?.on).toBe(true);
    answer({ access: true, settings: settings(false) });
    await checking;
    expect(outOfOffice.accounts[1].settings?.on).toBe(true);
    // The next one counts again.
    await outOfOffice.check([1]);
    expect(outOfOffice.accounts[1].settings?.on).toBe(false);
  });

  it("keep the time you see in the date boxes", () => {
    expect(toLocalInput(at(5, 7))).toBe("2026-12-05T07:00");
    expect(fromLocalInput("2026-12-05T07:00")).toBe(at(5, 7));
    expect([toLocalInput(null), fromLocalInput("")]).toEqual(["", null]);
  });
});
