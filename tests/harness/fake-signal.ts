// Stands in for the program that talks to Signal (signal-helper/): the app (debug builds,
// PEETMAIL_SIGNAL_ADDR) speaks to this over TCP as it does to that over its stdin and stdout,
// in the same lines of JSON (src-tauri/src/chat/signal/wire.rs). Everything in the app but
// starting the program is the real thing.

import { createServer, type Socket } from "node:net";
import { createInterface } from "node:readline";
import { PIXEL_PNG } from "./fixtures.ts";

type Json = Record<string, any>;
export type SignalCall = Json & { op: string };

const id = (n: number) => `00000000-0000-4000-8000-00000000000${n}`;
export const ME = `${id(1)}@signal`;
export const ROSA = `${id(2)}@signal`;
export const TOM = `${id(3)}@signal`;
export const NEWCOMER = `${id(9)}@signal`;
export const FAMILY = `${"ab".repeat(32)}@group`;
export const NUMBER = "+61400000001";
/** A message's id in the window. */
export const messageId = (from: string, at: number) => `${at}.${from.split("@")[0]}`;

/** One run of the program. */
type Run = { socket: Socket; path: string | null; name: string | null; asked: Set<string> };

/** `phone`: another stand-in for a program that's linked to the same phone, with the same history. */
export async function startFakeSignal(phone?: { past: Json[] }) {
  const runs: Run[] = [];
  const calls: SignalCall[] = [];
  /** Session files a phone has said yes to. */
  const linked = new Set<string>();
  const waiting = new Map<number, (kept: boolean) => void>();
  let fail: ((c: SignalCall) => string | null) | null = null;
  let protocol = 1;
  let behind = false;
  let missed = 0;
  let n = 0;
  let clock = 0;

  const now = () => runs.findLast((r) => !r.socket.destroyed);
  const say = (run: Run | undefined, v: Json) => run?.socket.write(JSON.stringify(v) + "\n");

  const connected = (run: Run | undefined) => {
    say(run, { type: "connected" });
    if (behind) return;
    say(run, { type: "caughtUp" });
    say(run, { type: "history", state: "done" });
  };

  const answer = (c: SignalCall): unknown => {
    if (c.op === "send") return { files: (c.images as Json[]).map((i, n) => ({ kind: "image", type: i.type, width: i.width, height: i.height, pointer: `sent-${n}` })), missed };
    if (c.op === "lookUp") return c.number === "+61400000009" ? { id: NEWCOMER, number: c.number } : null;
    if (c.op === "download") return { data: PIXEL_PNG };
    return null;
  };

  const server = createServer((socket) => {
    const run: Run = { socket, path: null, name: null, asked: new Set() };
    runs.push(run);
    socket.on("error", () => {});
    say(run, { type: "hello", protocol });
    const lines = createInterface({ input: socket });
    // It passes the socket's on.
    lines.on("error", () => {});
    lines.on("line", (line) => {
      const c = JSON.parse(line) as SignalCall;
      const n = c.ack ?? c.nack;
      if (n !== undefined) {
        waiting.get(n)?.(c.ack !== undefined);
        waiting.delete(n);
        return;
      }
      if (c.op === "open") {
        if (!/^[0-9a-f]{64}$/.test(c.key)) return say(run, { re: c.id, error: "other" });
        [run.path, run.name] = [c.path, c.name];
        return say(run, { re: c.id, ok: { linked: linked.has(c.path) } });
      }
      const refused = fail?.(c);
      calls.push({ ...c, refused: refused ?? undefined });
      if (refused) return say(run, { re: c.id, error: refused });
      if (c.op === "unlink") {
        linked.delete(run.path!);
        // Its connection can go before it has the answer.
        say(run, { type: "loggedOut" });
      }
      say(run, { re: c.id, ok: answer(c) });
      if (c.op === "connect") connected(run);
      run.asked.add(c.op);
    });
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));

  const until = async <T>(what: string, ok: () => T): Promise<NonNullable<T>> => {
    const deadline = Date.now() + 15_000;
    for (;;) {
      const got = ok();
      if (got) return got;
      if (Date.now() > deadline) throw new Error(`the app never ${what}`);
      await new Promise((r) => setTimeout(r, 25));
    }
  };

  /** The same each time the phone is linked. */
  const all = phone?.past ?? past();

  const fake = {
    addr: `127.0.0.1:${(server.address() as { port: number }).port}`,
    calls,
    past: all,
    /** What went through. */
    of: (op: string) => calls.filter((c) => c.op === op && !c.refused),
    /** Gives a code for what's to go wrong. */
    set fail(which: ((c: SignalCall) => string | null) | null) {
      fail = which;
    },
    /** How many people in a group a message doesn't get to. */
    set missed(n: number) {
      missed = n;
    },
    /** Whether messages are still waiting for it when it connects. */
    set behind(yes: boolean) {
      behind = yes;
      if (!yes) fake.say({ type: "caughtUp" });
    },
    set protocol(p: number) {
      protocol = p;
    },
    runs: () => runs.length,
    running: () => runs.filter((r) => !r.socket.destroyed).length,
    say: (v: Json) => say(now(), v),
    /** Something that has to be kept. Resolves once the app says it is; false when it can't. */
    tell(v: Json): Promise<boolean> {
      const tell = ++n;
      const kept = new Promise<boolean>((done, no) => {
        waiting.set(tell, done);
        setTimeout(() => no(new Error(`the app never answered ${v.type}`)), 15_000).unref();
      });
      say(now(), { ...v, tell });
      return kept;
    },
    message: (chat: string, from: string, what: Json) => fake.tell({ type: "message", message: { chat, from, at: fake.time(), ...what } }),
    /** Someone writes. Returns when, which with who names the message. */
    async receive(chat: string, from: string, text: string, more: Json = {}): Promise<number> {
      const at = fake.time();
      await fake.tell({ type: "message", message: { chat, from, at, said: { text, ...more } } });
      return at;
    },
    /** Now, and never the same twice. */
    time: () => (clock = Math.max(clock + 1, Date.now())),
    asked: (op: string) => until(`asked to ${op}`, () => now()?.asked.has(op)),
    /** The program crashes. */
    crash: () => now()?.socket.destroy(),
    /** Shows a code. */
    code: () => fake.say({ type: "code", code: "sgnl://linkdevice?uuid=x&pub_key=y" }),
    /** The phone scans it and says yes. */
    async scan() {
      linked.add(now()!.path!);
      fake.say({ type: "scanned" });
      await fake.tell({ type: "linked", aci: ME, number: NUMBER });
      fake.say({ type: "connected" });
      if (!behind) fake.say({ type: "caughtUp" });
    },
    /** And sends what it has. */
    async history() {
      fake.say({ type: "history", state: "waiting" });
      await fake.tell({ type: "people", people: [{ id: ROSA, name: "Rosa Diaz", number: "+61400000002" }, { id: TOM, profile: "Tommy" }] });
      for (const [i, p] of all.entries()) await fake.tell({ type: "past", past: { last: true, done: i + 1, total: all.length, ...p } });
      fake.say({ type: "history", state: "done" });
    },
    async link() {
      await fake.scan();
      await fake.history();
    },
    close: () => new Promise<void>((done) => (runs.forEach((r) => r.socket.destroy()), server.close(() => done()))),
  };
  return fake;
}

/** What Rosa's last message goes by, to answer it or see it read. */
export const LAST = { at: 0 };

function past(): Json[] {
  const at = (minutes: number) => Date.now() - minutes * 60_000;
  LAST.at = at(20);
  const rosa = (minutes: number, said: Json, more: Json = {}) => ({ chat: ROSA, from: ROSA, at: at(minutes), said, ...more });
  const bold = (start: number, length: number) => ({ start, length, style: "b" });
  return [
    {
      chat: ROSA,
      messages: [
        rosa(60 * 24 * 40, { text: "Happy birthday!" }),
        { chat: ROSA, from: ME, at: at(50), said: { text: "Are you coming on Sunday?", ranges: [bold(8, 6)] } },
        rosa(45, { text: "The timetables", files: [{ kind: "file", name: "Trains.pdf", pointer: "t", type: "application/pdf" }, { kind: "file", name: "Buses.pdf", pointer: "b", type: "application/pdf" }] }),
        rosa(44, { text: "And the view", files: [{ kind: "image", pointer: "p", type: "image/png", width: 640, height: 480 }, { kind: "image", pointer: "q", type: "image/png", width: 640, height: 480 }] }),
        { ...rosa(20, { text: "See you at noon" }), at: LAST.at, unread: true },
      ],
    },
    {
      chat: FAMILY,
      group: { id: FAMILY, title: "Family", members: [ME, ROSA, TOM] },
      messages: [
        { chat: FAMILY, from: TOM, at: at(100), said: { text: "Who has the keys?" }, reactions: [{ from: ROSA, emoji: "👍", at: at(99) }] },
        { chat: FAMILY, from: ROSA, at: at(95), said: { text: "Good <b>morning</b>, it was a \u{1F40D} spoiler", ranges: [{ start: 33, length: 7, style: "h" }] } },
        { chat: FAMILY, from: ROSA, at: at(94), said: { text: "\u{FFFC} does", ranges: [{ start: 0, length: 1, who: ME }], quote: { from: TOM, at: 1, text: "Who has the keys?" } } },
      ],
    },
    { chat: NEWCOMER, archived: true, messages: [{ chat: NEWCOMER, from: NEWCOMER, at: at(60 * 24), said: { text: "Old news" } }] },
  ];
}
