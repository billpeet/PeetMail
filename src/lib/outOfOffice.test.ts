import { describe, expect, it, vi } from "vitest";

vi.mock("./api", () => ({ api: {} }));
const { active, describe: say, fromLocalInput, toLocalInput } = await import("./outOfOffice.svelte");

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

  it("keep the time you see in the date boxes", () => {
    expect(toLocalInput(at(5, 7))).toBe("2026-12-05T07:00");
    expect(fromLocalInput("2026-12-05T07:00")).toBe(at(5, 7));
    expect([toLocalInput(null), fromLocalInput("")]).toEqual(["", null]);
  });
});
