import { beforeEach, expect, test, vi } from "vitest";
import type { CalendarEvent } from "./api";

const api = vi.hoisted(() => ({ searchEvents: vi.fn(), searchEventsServer: vi.fn(), listEvents: vi.fn(async () => []), fetchEvents: vi.fn(async () => []) }));
vi.mock("./api", () => ({ api }));
vi.mock("./accounts.svelte", () => ({ visibility: { isHidden: (id: number) => id === 9, hidden: [9] } }));
const { arrange, eventSearch } = await import("./eventSearch.svelte");

const now = new Date("2027-01-15T12:00:00Z");
let ids = 0;
const event = (remoteId: string, day: string, over: Partial<CalendarEvent> = {}) =>
  ({ id: ++ids, accountId: 1, remoteId, startAt: `${day}T10:00:00Z`, endAt: `${day}T11:00:00Z`, isAllDay: false, eventType: "singleInstance", seriesMasterId: null, shown: true, ...over }) as CalendarEvent;
const names = (events: CalendarEvent[]) => arrange(events, now).map((g) => [g.title, g.events.map((e) => e.remoteId)]);

beforeEach(() => {
  vi.useFakeTimers({ now });
  api.searchEvents.mockReset().mockResolvedValue([]);
  api.searchEventsServer.mockReset().mockResolvedValue({ events: [], failed: [] });
  eventSearch.end();
});

test("what's coming is first, soonest on top; what's been is latest on top", () => {
  expect(names([event("june", "2027-06-01"), event("old", "2025-01-01"), event("next", "2027-01-16"), event("last", "2027-01-14")])).toEqual([["Coming up", ["next", "june"]], ["Earlier", ["last", "old"]]]);
});

test("a series shows its next and its last time, and itself only when none of them is here", () => {
  const of = (id: string, day: string) => event(id, day, { seriesMasterId: "s", eventType: "occurrence" });
  const master = event("s", "2020-01-01", { eventType: "seriesMaster" });
  const times = [of("a", "2027-01-08"), of("b", "2027-01-14"), of("c", "2027-01-21"), of("d", "2027-01-28")];
  expect(names([...times, master])).toEqual([["Coming up", ["c"]], ["Earlier", ["b"]]]);
  expect(names([master])).toEqual([["Repeating events", ["s"]]]);
  expect(names([...times, { ...master, accountId: 2 }]).at(-1), "another account's").toEqual(["Repeating events", ["s"]]);
});

test("what's here shows at once, then what the server adds, each once", async () => {
  const [here, far] = [event("here", "2027-02-01"), event("far", "2028-02-01")];
  api.searchEvents.mockResolvedValue([here, event("hidden", "2027-02-02", { accountId: 9 }), event("off", "2027-02-03", { shown: false })]);
  api.searchEventsServer.mockResolvedValue({ events: [here, far], failed: ["b@x.com"] });
  eventSearch.start();
  eventSearch.set("roof");
  await vi.advanceTimersByTimeAsync(50);
  expect(eventSearch.results.map((e) => e.remoteId)).toEqual(["here"]);
  expect(eventSearch.looking).toBe(true);
  await vi.advanceTimersByTimeAsync(500);
  expect(eventSearch.results.map((e) => e.remoteId)).toEqual(["here", "far"]);
  expect([eventSearch.looking, eventSearch.failed]).toEqual([false, ["b@x.com"]]);
});

test("servers are asked once you stop typing, and a late answer to other words is dropped", async () => {
  let late!: (v: unknown) => void;
  api.searchEventsServer.mockImplementationOnce(() => new Promise((r) => (late = r)));
  for (const q of ["r", "ro", "roo", "roof"]) eventSearch.set(q);
  await vi.advanceTimersByTimeAsync(500);
  expect(api.searchEventsServer.mock.calls).toEqual([["roof", [9]]]);
  expect(api.searchEvents, "one letter finds too much").not.toHaveBeenCalledWith("r");
  eventSearch.set("plan");
  late({ events: [event("roof", "2027-02-01")], failed: [] });
  await vi.advanceTimersByTimeAsync(500);
  expect(eventSearch.results).toEqual([]);
});

test("one that moved since it was last seen here is where the server says", async () => {
  const old = event("moved", "2028-02-01");
  const now = { ...old, startAt: "2028-03-01T10:00:00Z", endAt: "2028-03-01T11:00:00Z" };
  api.searchEvents.mockResolvedValueOnce([old]).mockResolvedValue([now]);
  api.searchEventsServer.mockResolvedValue({ events: [now], failed: [] });
  eventSearch.start();
  eventSearch.set("roof");
  await vi.advanceTimersByTimeAsync(500);
  expect(eventSearch.results.map((e) => e.startAt)).toEqual(["2028-03-01T10:00:00Z"]);
});

test("an event or series deleted from the results goes from them", async () => {
  const far = event("far", "2028-02-01");
  api.searchEventsServer.mockResolvedValue({ events: [far, event("s", "2020-01-01", { eventType: "seriesMaster" })], failed: [] });
  eventSearch.start();
  eventSearch.set("roof");
  await vi.advanceTimersByTimeAsync(500);
  eventSearch.move(1);
  expect([eventSearch.results.length, eventSearch.active]).toEqual([2, 1]);
  api.searchEvents.mockResolvedValue([]);
  await eventSearch.refresh();
  expect([eventSearch.results.length, eventSearch.active]).toEqual([0, 0]);
});
