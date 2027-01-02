// The live stream (GET /v1/live): what happens to a user's hooks, passed to their devices as
// server-sent events. Kept in memory only. The last few hundred are remembered, so a device
// that lost its connection hears what it missed instead of having to look everywhere.
import { randomBytes } from "node:crypto";
import type { LiveEvent } from "#lib/protocol.js";

/** Events remembered per user. */
const REMEMBER = 500;
/** Proxies drop a connection that says nothing for a minute or so. */
const BEAT_MS = 25_000;
/** Streams one device may have open: a dropped one can take a while to be noticed. */
const PER_DEVICE = 5;
/** Bytes waiting for a device that has stopped reading, before it's cut off; each event counts for `EACH` more. */
const BACKLOG = 4 * 1024 * 1024;
const EACH = 1024;
const BEAT = new TextEncoder().encode(":\n\n");

type Stream = { userId: number; deviceId: number; send: (text: Uint8Array) => boolean; close: (end?: () => void) => void };
type User<Event> = { count: number; log: { n: number; event: Event }[] };

export function createLive<Event extends { type: string } = LiveEvent>(changed: (who: { userId: number; deviceId: number }, connected: boolean) => void = () => {}, perDevice = PER_DEVICE) {
  // Ids from before a restart mean nothing after it.
  const run = randomBytes(6).toString("hex");
  const users = new Map<number, User<Event>>();
  const streams = new Set<Stream>();

  const user = (id: number) => users.get(id) ?? users.set(id, { count: 0, log: [] }).get(id)!;
  const text = new TextEncoder();
  const frame = (event: Event | { type: "gap" } | { type: "ready" }, n?: number) => `${n === undefined ? "" : `id: ${run}-${n}\n`}data: ${JSON.stringify(event)}\n\n`;

  function gone(s: Stream) {
    if (![...streams].some((o) => o.deviceId === s.deviceId)) changed(s, false);
  }

  function close(which: (s: Stream) => boolean) {
    for (const s of [...streams].filter(which)) s.close();
  }

  return {
    close,

    /** Tells the user's devices, and those that come back later. */
    say(userId: number, event: Event) {
      const u = user(userId);
      u.log.push({ n: ++u.count, event });
      if (u.log.length > REMEMBER) u.log.shift();
      const said = text.encode(frame(event, u.count));
      for (const s of [...streams]) if (s.userId === userId) s.send(said);
    },

    /** Tells those of the user's devices that are listening, and nobody later. Returns whether any were. */
    pass(userId: number, event: Event, to: (deviceId: number) => boolean = () => true): boolean {
      const now = [...streams].filter((s) => s.userId === userId && to(s.deviceId));
      const said = text.encode(frame(event));
      return now.map((s) => s.send(said)).includes(true);
    },

    listening: (deviceId: number) => [...streams].some((s) => s.deviceId === deviceId),

    listen({ userId, deviceId }: { userId: number; deviceId: number }, lastId: string | null): ReadableStream<Uint8Array> {
      let stream: Stream;
      const source: UnderlyingDefaultSource<Uint8Array> = {
        start(controller) {
          const beat = setInterval(() => stream.send(BEAT), BEAT_MS);
          beat.unref();
          stream = {
            userId,
            deviceId,
            send(said) {
              if ((controller.desiredSize ?? 0) > -BACKLOG) {
                controller.enqueue(said);
                return true;
              }
              // An error, unlike an end, lets go of all that's waiting.
              this.close(() => controller.error(new Error("the device stopped reading")));
              return false;
            },
            close(end = () => controller.close()) {
              clearInterval(beat);
              if (!streams.delete(this)) return;
              end();
              gone(this);
            },
          };
          const mine = [...streams].filter((s) => s.deviceId === deviceId);
          const first = !mine.length;
          // Added before the oldest make way, so that it never looks as if it had gone.
          streams.add(stream);
          for (const s of mine.slice(0, Math.max(0, mine.length + 1 - perDevice))) s.close();
          if (first) changed(stream, true);

          const u = user(userId);
          const [, from, n] = lastId?.match(/^(\w+)-(\d+)$/) ?? [];
          const known = from === run && Number(n) <= u.count && Number(n) >= u.count - u.log.length;
          let hello = known ? "" : frame({ type: "gap" });
          if (known) for (const e of u.log) if (e.n > Number(n)) hello += frame(e.event, e.n);
          stream.send(text.encode(hello + frame({ type: "ready" }, u.count)));
        },
        cancel() {
          if (streams.delete(stream)) gone(stream);
          stream.close();
        },
      };
      return new ReadableStream(source, { highWaterMark: 0, size: (said) => said.byteLength + EACH });
    },

    /** The sync account is gone. */
    forget(userId: number) {
      close((s) => s.userId === userId);
      users.delete(userId);
    },
  };
}
