import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { LiveEvent } from "#lib/protocol.js";
import { createLive } from "./live.js";

const DESK = { userId: 1, deviceId: 10 };
const LAPTOP = { userId: 1, deviceId: 11 };
const STRANGER = { userId: 2, deviceId: 20 };
const change = (n: number): LiveEvent => ({ type: "change", hook: "h", changeType: "created", resource: `chats('a')/messages('${n}')` });

beforeEach(() => void vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] }));
afterEach(() => void vi.useRealTimers());

/** Reads what a stream has said so far, as events with their ids. */
function reader(stream: ReadableStream<Uint8Array>) {
  const r = stream.getReader();
  const state = { ended: false, cutOff: false, lastId: null as string | null, beats: 0 };
  /** One read at a time: a read that's given up on would take what comes next with it. */
  let reading: ReturnType<typeof r.read> | null = null;
  async function said(): Promise<LiveEvent[]> {
    const out: LiveEvent[] = [];
    for (;;) {
      const next = await Promise.race([(reading ??= r.read()), new Promise<null>((done) => setImmediate(() => done(null)))]).catch(() => "cut off" as const);
      if (next === "cut off") return ((state.cutOff = true), out);
      if (!next) return out;
      reading = null;
      if (next.done) return ((state.ended = true), out);
      for (const part of new TextDecoder().decode(next.value).split("\n\n").filter(Boolean)) {
        if (part === ":") state.beats++;
        state.lastId = part.match(/^id: (.+)$/m)?.[1] ?? state.lastId;
        const data = part.match(/^data: (.+)$/m)?.[1];
        if (data) out.push(JSON.parse(data));
      }
    }
  }
  return { state, said, cancel: () => r.cancel() };
}

test("every device of the user hears, and nobody else", async () => {
  const live = createLive();
  const [desk, laptop, stranger] = [DESK, LAPTOP, STRANGER].map((d) => reader(live.listen(d, null)));
  for (const r of [desk, laptop, stranger]) expect(await r.said()).toEqual([{ type: "gap" }, { type: "ready" }]);
  live.say(1, change(1));
  expect(await desk.said()).toEqual([change(1)]);
  expect(await laptop.said()).toEqual([change(1)]);
  expect(await stranger.said()).toEqual([]);
});

test("a device that comes back hears what it missed, in order, and only that", async () => {
  const live = createLive();
  const before = reader(live.listen(DESK, null));
  live.say(1, change(1));
  await before.said();
  await before.cancel();
  live.say(1, change(2));
  live.say(1, change(3));
  const after = reader(live.listen(DESK, before.state.lastId));
  expect(await after.said()).toEqual([change(2), change(3), { type: "ready" }]);
  // Nothing happened: nothing to say, and no reason to look.
  await after.cancel();
  expect(await reader(live.listen(DESK, after.state.lastId)).said()).toEqual([{ type: "ready" }]);
});

test("missing too much, or the server restarting, is a gap", async () => {
  const live = createLive();
  const first = reader(live.listen(DESK, null));
  await first.said();
  const id = first.state.lastId;
  await first.cancel();
  for (let i = 0; i < 500; i++) live.say(1, change(i));
  expect((await reader(live.listen(DESK, id)).said()).length, "all 500 are remembered").toBe(501);
  live.say(1, change(500));
  expect(await reader(live.listen(DESK, id)).said()).toEqual([{ type: "gap" }, { type: "ready" }]);
  expect(await reader(createLive().listen(DESK, id)).said()).toEqual([{ type: "gap" }, { type: "ready" }]);
  expect(await reader(live.listen(DESK, "nonsense")).said()).toEqual([{ type: "gap" }, { type: "ready" }]);
});

test("a quiet stream still says something now and then", async () => {
  const live = createLive();
  const r = reader(live.listen(DESK, null));
  await r.said();
  vi.advanceTimersByTime(60_000);
  await r.said();
  expect(r.state.beats).toBe(2);
});

test("a device's oldest stream makes way, and one that stopped reading is cut off", async () => {
  const live = createLive();
  const many = Array.from({ length: 6 }, () => reader(live.listen(DESK, null)));
  for (const r of many) await r.said();
  expect(many.map((r) => r.state.ended)).toEqual([true, false, false, false, false, false]);
  const stuck = live.listen(LAPTOP, null);
  for (let i = 0; i < 1000; i++) live.say(1, change(i));
  expect(live.listening(LAPTOP.deviceId), "that's only a burst").toBe(true);
  for (let i = 0; i < 5000; i++) live.say(1, change(i));
  expect(live.listening(LAPTOP.deviceId)).toBe(false);
  const r = reader(stuck);
  // What was waiting for it isn't kept.
  expect([await r.said(), r.state.cutOff]).toEqual([[], true]);
  // A few that are large weigh as much.
  const large = live.listen(LAPTOP, null);
  for (let i = 0; i < 12; i++) live.pass(1, { type: "say", bridge: "b", device: 1, word: "x".repeat(384 * 1024) });
  expect([live.listening(LAPTOP.deviceId), (await reader(large).said()).length]).toEqual([false, 0]);
  // Something it's cut off over hasn't reached it.
  live.listen(LAPTOP, null);
  const fits = () => live.pass(1, { type: "say", bridge: "b", device: 1, word: "x".repeat(384 * 1024) }, (d) => d === LAPTOP.deviceId);
  const reached = Array.from({ length: 12 }, fits);
  expect([reached[0], reached.at(-1), reached.filter(Boolean).length]).toEqual([true, false, 11]);
});
