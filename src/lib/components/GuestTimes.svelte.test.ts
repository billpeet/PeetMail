// @vitest-environment happy-dom
import { flushSync, mount, unmount, type ComponentProps } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { CalendarEvent, EditAttendee } from "../api";

type Busy = { start: string; end: string; status: "busy" | "tentative" | "oof" };
const fake = vi.hoisted(() => ({
  /** Whoever isn't here can't be seen. */
  busy: {} as Record<string, Busy[]>,
  joined: false,
  needs: null as string | null,
  events: [] as unknown[],
  missing: [] as string[],
}));
vi.mock("#lib/api.js", async (original) => {
  const real = await original<typeof import("../api")>();
  return {
    ...real,
    onCalendarChanged: async () => () => {},
    api: {
      ...real.api,
      availability: async (_: number, addresses: string[]) => ({ needs: fake.needs, unsupported: false, people: fake.needs ? [] : addresses.map((address) => ({ address, known: !!fake.busy[address], joined: fake.joined, busy: fake.busy[address] ?? [] })) }),
      listEvents: async () => fake.events,
      fetchEvents: async () => fake.missing,
    },
  };
});
vi.mock("#lib/mail.svelte.js", () => ({ mail: { overlay: "editevent" } }));

import { FreeBusy } from "../availability.svelte";
import GuestTimes from "./GuestTimes.svelte";

// A Monday, far enough ahead to be beyond the synced calendar.
const monday = new Date(new Date().getFullYear() + 1, 5, 1);
while (monday.getDay() !== 1) monday.setDate(monday.getDate() + 1);
const at = (day: number, h: number, m = 0) => new Date(monday.getFullYear(), monday.getMonth(), monday.getDate() + day, h, m);
const busy = (start: Date, end: Date, status: Busy["status"] = "busy"): Busy => ({ start: start.toISOString(), end: end.toISOString(), status });
const guest = (address: string, over: Partial<EditAttendee> = {}): EditAttendee => ({ name: null, address, optional: false, response: null, ...over });
const event = (remoteId: string, start: Date, end: Date, over = {}) => ({ remoteId, accountId: 1, subject: "Daily", organizerAddress: "me@x.com", seriesMasterId: null, startAt: start.toISOString(), endAt: end.toISOString(), isAllDay: false, isCancelled: false, isOrganizer: true, response: "organizer", showAs: "busy", yours: true, ...over }) as unknown as CalendarEvent;

let shown: Record<string, unknown> | null = null;
const all = (id: string) => [...document.querySelectorAll<HTMLElement>(`[data-testid=${id}]`)];
const text = (id: string) => all(id)[0]?.textContent?.trim();
const states = () => Object.fromEntries(all("guest-times-state").map((e) => [e.dataset.address, e.textContent]));
const suggested = () => all("guest-times-free").map((e) => e.dataset.start);

async function show(props: Partial<ComponentProps<typeof GuestTimes>> & { start: Date; end: Date; guests: EditAttendee[] }) {
  shown = mount(GuestTimes, { target: document.body, props: { found: new FreeBusy(), accountId: 1, onpick: () => {}, ...props } });
  flushSync(); // it starts looking
  await vi.waitFor(() => expect(all("guest-times")[0].dataset.loading).toBe("false"), { timeout: 3000 });
  flushSync();
}
beforeEach(() => {
  Object.assign(fake, { busy: {}, joined: false, needs: null, events: [], missing: [] });
  localStorage.clear();
});
afterEach(async () => {
  if (shown) await unmount(shown);
  shown = null;
});

test("a calendar of yours that couldn't be had doesn't make you free", async () => {
  fake.busy = { "priya@x.com": [] };
  fake.missing = ["me@y.com"];
  await show({ start: at(0, 10), end: at(0, 11), guests: [guest("priya@x.com")] });
  expect(states()).toEqual({ "": "Can't tell", "priya@x.com": "Free" });
  expect(text("guest-times-summary")).toBe("Everyone PeetMail can see is free then");
  expect(text("guest-times-own-note")).toContain("me@y.com");
  expect(text("guest-times-next")).toBe("Next free, not counting all of your own calendar:");
  fake.missing = [];
  all("guest-times-own-retry")[0].click();
  await vi.waitFor(() => expect(text("guest-times-summary")).toBe("Everyone's free then"), { timeout: 3000 });
  expect(text("guest-times-next")).toBe("Next free:");
});

test("suggestions say who has to be there and can't be seen", async () => {
  fake.busy = { "priya@x.com": [busy(at(0, 11), at(0, 17))] };
  await show({ start: at(0, 10), end: at(0, 11), guests: [guest("priya@x.com"), guest("ana@y.com", { name: "Ana" }), guest("olu@y.com", { optional: true })] });
  expect(text("guest-times-next")).toBe("Next free, not counting Ana:");
  expect(suggested()[0]).toBe(at(1, 9).toISOString());
});

test("a series moved to another day isn't in its own way", async () => {
  const days = [0, 1, 2, 3, 4];
  fake.busy = { "priya@x.com": days.map((d) => busy(at(d, 10), at(d, 11))) };
  fake.events = days.map((d) => event(`s${d}`, at(d, 10), at(d, 11), { seriesMasterId: "s" }));
  const editing = { accountId: 1, remoteId: "s0", seriesMasterId: "s", series: true };
  const was = { start: at(0, 10), end: at(0, 11), guests: ["priya@x.com"] };
  await show({ start: at(1, 10), end: at(1, 11), guests: [guest("priya@x.com")], editing, was, repeats: true });
  expect(states()).toEqual({ "": "Free", "priya@x.com": "Free" });
  expect(text("guest-times-summary")).toBe("Everyone's free the first time");
});

test("a guest who's away is away at the meeting's own time too", async () => {
  fake.busy = { "priya@x.com": [busy(at(-1, 0), at(5, 0), "oof")] };
  await show({ start: at(0, 10), end: at(0, 11), guests: [guest("priya@x.com")], editing: { accountId: 1, remoteId: "it", seriesMasterId: null, series: false }, was: { start: at(0, 10), end: at(0, 11), guests: ["priya@x.com"] } });
  expect(states()["priya@x.com"]).toBe("Away");
});

test("what's on in the day is there to be read, not only seen", async () => {
  fake.busy = { "priya@x.com": [busy(at(0, 13), at(0, 14), "tentative"), busy(at(2, 9), at(2, 10))] };
  await show({ start: at(0, 10), end: at(0, 11), guests: [guest("priya@x.com")] });
  const spoken = all("guest-times-spoken").find((e) => e.dataset.address === "priya@x.com")!.textContent!;
  expect(spoken.trim()).toMatch(/^Maybe busy [^,]+$/);
});

test("Google's permission can still be given after Not now", async () => {
  fake.needs = "calendar.events.freebusy";
  await show({ start: at(0, 10), end: at(0, 11), guests: [guest("priya@x.com")] });
  all("guest-times-not-now")[0].click();
  flushSync();
  expect(all("guest-times-permission")).toEqual([]);
  all("guest-times-ask")[0].click();
  flushSync();
  expect(all("guest-times-allow").length).toBe(1);
});
