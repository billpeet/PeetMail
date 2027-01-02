import { beforeEach, expect, test, vi } from "vitest";

const api = vi.hoisted(() => ({ availability: vi.fn(), listEvents: vi.fn(async () => [] as unknown[]), fetchEvents: vi.fn(async () => [] as string[]) }));
vi.mock("./api", () => ({ api }));
vi.mock("./accounts.svelte", () => ({ visibility: { isHidden: () => true } }));

import { AHEAD, DAYS, FreeBusy, searchEnd } from "./availability.svelte";
import { addDays, startOfDay } from "./calendar.svelte";

const today = startOfDay(new Date());
const nobody = { needs: null, unsupported: false };
const free = (addresses: string[]) => ({ ...nobody, people: addresses.map((address) => ({ address, known: true, joined: false, busy: [] })) });

beforeEach(() => {
  vi.useFakeTimers({ now: Date.now() });
  api.availability.mockReset().mockImplementation(async (_: number, addresses: string[]) => free(addresses));
  api.listEvents.mockReset().mockResolvedValue([]);
  api.fetchEvents.mockReset().mockResolvedValue([]);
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
  // Too near the end of what's here to say when they're next free.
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
  late({ ...nobody, people: [{ address: "a@x.com", known: false, joined: false, busy: [] }] });
  await settle();
  expect(f.people.get("a@x.com")).toEqual({ busy: [], joined: false });
});

test("someone who can't be seen, and a failed lookup, are never free", async () => {
  api.availability.mockResolvedValueOnce({ ...nobody, people: [{ address: "a@x.com", known: false, joined: false, busy: [] }] }).mockRejectedValueOnce(new Error("offline"));
  const f = new FreeBusy();
  f.want(1, ["a@x.com"], today, null);
  await settle();
  expect(f.people.get("a@x.com")).toBeNull();
  f.want(1, ["a@x.com", "b@x.com"], today, null);
  await settle();
  expect([f.error, f.loading, f.people.has("b@x.com")]).toEqual([true, false, false]);
});

test("free times can always be looked for a whole fortnight on from the day chosen", async () => {
  const f = new FreeBusy();
  for (const day of [0, 7, 13, 14, 15, 20, -3]) {
    f.want(1, ["a@x.com"], addDays(today, day), null);
    await settle();
    expect(+f.until!, `day ${day}`).toBeGreaterThanOrEqual(+searchEnd(addDays(today, day)));
  }
  expect(searchEnd(addDays(today, -3)), "what's been is no use").toEqual(addDays(today, AHEAD));
});

const e = (remoteId: string, h: number, over = {}) => ({ remoteId, subject: remoteId, organizerAddress: null, seriesMasterId: null, startAt: new Date(today.getTime() + h * 3_600_000).toISOString(), endAt: new Date(today.getTime() + (h + 1) * 3_600_000).toISOString(), isAllDay: false, isCancelled: false, isOrganizer: true, response: "organizer", showAs: "busy", accountId: 1, yours: true, ...over });
const hour = (b: { start: number }) => (b.start - today.getTime()) / 3_600_000;
async function own(editing: Parameters<FreeBusy["want"]>[3]) {
  const f = new FreeBusy();
  f.want(1, ["a@x.com"], today, editing);
  await settle();
  return { own: f.own.map(hour), its: f.its.map(hour) };
}

test("your own events count, hidden calendars too, but not the one being edited or its series", async () => {
  // The last is another account's, that happens to have the same id.
  api.listEvents.mockResolvedValue([e("it", 9), e("other", 11), e("s1", 13, { seriesMasterId: "s" }), e("s2", 15, { seriesMasterId: "s" }), e("it", 17, { accountId: 2, seriesMasterId: "s" }), e("holiday", 18, { yours: false })]);
  expect(await own({ accountId: 1, remoteId: "it", seriesMasterId: null, series: false })).toEqual({ own: [11, 13, 15, 17], its: [9] });
  expect(await own({ accountId: 1, remoteId: "s1", seriesMasterId: "s", series: false })).toEqual({ own: [9, 11, 15, 17], its: [13] });
  expect(await own({ accountId: 1, remoteId: "s1", seriesMasterId: "s", series: true })).toEqual({ own: [9, 11, 17], its: [13, 15] });
  // Opened by the series itself.
  expect(await own({ accountId: 1, remoteId: "s", seriesMasterId: null, series: true })).toEqual({ own: [9, 11, 17], its: [13, 15] });
});

test("the invitation to it in another of your accounts or calendars isn't in its way; another meeting then is", async () => {
  const mine = { organizerAddress: "me@x.com", subject: "Budget" };
  api.listEvents.mockResolvedValue([e("it", 9, mine), e("copy", 9, { ...mine, organizerAddress: "ME@x.com", accountId: 2 }), e("team/it", 9, { ...mine, calendarId: "team" }), e("else", 9, { ...mine, subject: "Roof", accountId: 2 })]);
  expect(await own({ accountId: 1, remoteId: "it", seriesMasterId: null, series: false })).toEqual({ own: [9], its: [9, 9, 9] });
});

test("you aren't known to be free until your calendar is here, nor when some of it couldn't be had", async () => {
  let answer!: (missing: string[]) => void;
  api.fetchEvents.mockImplementationOnce(() => new Promise((r) => (answer = r)));
  const f = new FreeBusy();
  const day = addDays(today, 150); // beyond what's synced
  f.want(1, ["a@x.com"], day, null);
  expect(f.ownLoading).toBe(true);
  await settle();
  expect([f.loading, f.ownLoading]).toEqual([false, true]);
  answer(["me@y.com"]);
  await settle();
  expect([f.ownLoading, f.ownMissing]).toEqual([false, ["me@y.com"]]);
  // Trying again asks for it all.
  f.startOver();
  f.want(1, ["a@x.com"], day, null);
  await settle();
  expect([f.ownLoading, f.ownMissing]).toEqual([false, []]);

  api.listEvents.mockRejectedValue(new Error("no"));
  f.want(1, ["a@x.com"], today, null);
  await settle();
  expect(f.ownMissing).toEqual(["your accounts"]);
});

test("a date being typed isn't asked about on the way", async () => {
  const f = new FreeBusy();
  for (const n of [200, 300, 400]) f.want(1, ["a@x.com"], addDays(today, n), null);
  await settle();
  expect([api.fetchEvents.mock.calls.length, api.availability.mock.calls.length]).toEqual([1, 1]);
});

test("a change to your calendar shows while you plan", async () => {
  const f = new FreeBusy();
  f.want(1, ["a@x.com"], today, null);
  await settle();
  api.listEvents.mockResolvedValue([e("new", 10)]);
  await f.refreshOwn();
  expect(f.own.map(hour)).toEqual([10]);
});
