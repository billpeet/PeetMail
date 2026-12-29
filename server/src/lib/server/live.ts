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
/** Events waiting for a device that has stopped reading, before it's cut off. */
const BACKLOG = 1000;

type Stream = { userId: number; deviceId: number; send: (text: string) => void; close: () => void };
type User = { count: number; log: { n: number; event: LiveEvent }[] };

export function createLive() {
  // Ids from before a restart mean nothing after it.
  const run = randomBytes(6).toString("hex");
  const users = new Map<number, User>();
  const streams = new Set<Stream>();

  const user = (id: number) => users.get(id) ?? users.set(id, { count: 0, log: [] }).get(id)!;
  const frame = (event: LiveEvent, n?: number) => `${n === undefined ? "" : `id: ${run}-${n}\n`}data: ${JSON.stringify(event)}\n\n`;

  function close(which: (s: Stream) => boolean) {
    for (const s of [...streams].filter(which)) s.close();
  }

  return {
    close,

    /** Tells the user's devices, and those that come back later. */
    say(userId: number, event: LiveEvent) {
      const u = user(userId);
      u.log.push({ n: ++u.count, event });
      if (u.log.length > REMEMBER) u.log.shift();
      for (const s of streams) if (s.userId === userId) s.send(frame(event, u.count));
    },

    listen({ userId, deviceId }: { userId: number; deviceId: number }, lastId: string | null): ReadableStream<Uint8Array> {
      const text = new TextEncoder();
      let stream: Stream;
      return new ReadableStream<Uint8Array>({
        start(controller) {
          const beat = setInterval(() => stream.send(":\n\n"), BEAT_MS);
          beat.unref();
          stream = {
            userId,
            deviceId,
            send(t) {
              if ((controller.desiredSize ?? 0) < -BACKLOG) this.close();
              else controller.enqueue(text.encode(t));
            },
            close() {
              clearInterval(beat);
              if (streams.delete(this)) controller.close();
            },
          };
          const mine = [...streams].filter((s) => s.deviceId === deviceId);
          for (const s of mine.slice(0, Math.max(0, mine.length + 1 - PER_DEVICE))) s.close();
          streams.add(stream);

          const u = user(userId);
          const [, from, n] = lastId?.match(/^(\w+)-(\d+)$/) ?? [];
          const known = from === run && Number(n) <= u.count && Number(n) >= u.count - u.log.length;
          let hello = known ? "" : frame({ type: "gap" });
          if (known) for (const e of u.log) if (e.n > Number(n)) hello += frame(e.event, e.n);
          stream.send(hello + frame({ type: "ready" }, u.count));
        },
        cancel() {
          streams.delete(stream);
          stream.close();
        },
      });
    },

    /** The sync account is gone. */
    forget(userId: number) {
      close((s) => s.userId === userId);
      users.delete(userId);
    },
  };
}
