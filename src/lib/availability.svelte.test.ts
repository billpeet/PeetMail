import { beforeEach, expect, test, vi } from "vitest";

const api = vi.hoisted(() => ({ availability: vi.fn(), listEvents: vi.fn(async () => [] as unknown[]), fetchEvents: vi.fn(async () => []) }));
vi.mock("./api", () => ({ api }));
vi.mock("./accounts.svelte", () => ({ visibility: { isHidden: () => true } }));

import { DAYS, FreeBusy } from "./availability.svelte";
import { addDays, startOfDay } from "./calendar.svelte";

const today = startOfDay(new Date());
const nobody = { needs: null, unsupported: false };
const free = (addresses: string[]) => ({ ...nobody, people: addresses.map((address) => ({ address, known: true, busy: [] })) });

beforeEach(() => {
  vi.useFakeTimers({ now: Date.now() });
  api.availability.mockReset().mockImplementation(async (_: number, addresses: string[]) => free(addresses));
  api.listEvents.mockReset().mockResolvedValue([]);
});
const settle = () => vi.advanceTimersByTimeAsync(300);

test("guests are asked about together, each once, and again for days further on", async () => {
  const f = new FreeBusy();
  f.want(1, ["A@x.com"], today, null);
  f.want(1, ["A@x.com", "b@x.com"], today, null);
  expect(f.loading).toBe(true);
  await settle();
  expect(api.availability.mock.calls.map((c) => c[1])).toEqual([["a@x.com", "b@x.com"]]);
  expect(f.loading).toBe(false);
  f.want(1, ["a@x.com", "b@x.com", "c@x.com"], addDays(today, 3), null);
  await settle();
  expect(api.availability.mock.calls.at(-1)![1]).toEqual(["c@x.com"]);
  // Too near the end of the fortnight to say when they're next free.
  f.want(1, ["a@x.com"], addDays(today, DAYS - 1), null);
  await settle();
  expect(api.availability.mock.calls.at(-1)![1]).toEqual(["a@x.com"]);
  expect(f.people.has("b@x.com")).toBe(false);
});

test("a guest taken out again before being asked about doesn't leave it looking", async () => {
  const f = new FreeBusy();
  f.want(1, ["a@x.com"], today, null);
  await settle();
  f.want(1, ["a@x.com", "b@x.com"], today, null);
  f.want(1, ["a@x.com"], today, null);
  expect(f.loading).toBe(false);
  await settle();
  expect(api.availability).toHaveBeenCalledTimes(1);
});

test("an answer for the account you've changed from is dropped", async () => {
  let late!: (v: unknown) => void;
  api.availability.mockImplementationOnce(() => new Promise((r) => (late = r)));
  const f = new FreeBusy();
  f.want(1, ["a@x.com"], today, null);
  await settle();
  f.want(2, ["a@x.com"], today, null);
  late({ ...nobody, people: [{ address: "a@x.com", known: false, busy: [] }] });
  await settle();
  expect(f.people.get("a@x.com")).toEqual([]);
});

test("someone who can't be seen, and a failed lookup, are never free", async () => {
  api.availability.mockResolvedValueOnce({ ...nobody, people: [{ address: "a@x.com", known: false, busy: [] }] }).mockRejectedValueOnce(new Error("offline"));
  const f = new FreeBusy();
  f.want(1, ["a@x.com"], today, null);
  await settle();
  expect(f.people.get("a@x.com")).toBeNull();
  f.want(1, ["a@x.com", "b@x.com"], today, null);
  await settle();
  expect([f.error, f.loading, f.people.has("b@x.com")]).toEqual([true, false, false]);
});

test("your own events count, hidden calendars too, but not the one being edited or its series", async () => {
  const e = (remoteId: string, h: number, over = {}) => ({ remoteId, seriesMasterId: null, startAt: new Date(today.getTime() + h * 3_600_000).toISOString(), endAt: new Date(today.getTime() + (h + 1) * 3_600_000).toISOString(), isAllDay: false, isCancelled: false, isOrganizer: true, response: "organizer", showAs: "busy", accountId: 1, ...over });
  api.listEvents.mockResolvedValue([e("it", 9), e("other", 11), e("s1", 13, { seriesMasterId: "s" }), e("s2", 15, { seriesMasterId: "s" })]);
  const hours = async (editing: Parameters<FreeBusy["want"]>[3]) => {
    const f = new FreeBusy();
    f.want(1, ["a@x.com"], today, editing);
    await settle();
    return f.own.map((b) => (b.start - today.getTime()) / 3_600_000);
  };
  expect(await hours({ remoteId: "it", seriesMasterId: null, series: false })).toEqual([11, 13, 15]);
  expect(await hours({ remoteId: "s1", seriesMasterId: "s", series: false })).toEqual([9, 11, 15]);
  expect(await hours({ remoteId: "s1", seriesMasterId: "s", series: true })).toEqual([9, 11]);
});
