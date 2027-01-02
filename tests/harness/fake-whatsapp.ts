// Stands in for WhatsApp: the app, or a chat bridge's program for it (debug builds,
// PEETMAIL_WHATSAPP_URL), asks here for what happens on its linked device and sends here what the
// user does (bridge/whatsapp/src/fake.rs, which also lists the shapes). Everything after that is
// the real thing.

import { createServer } from "node:http";
import { PIXEL_PNG } from "./fixtures.ts";

type Json = Record<string, any>;
export type WaMessage = { chat?: string; from?: string; fromMe?: boolean; id: string; at: number; pushName?: string; text?: string; quote?: { id: string; from: string; text: string }; mentions?: string[]; image?: [number, number]; document?: string; react?: [string, string]; edit?: [string, string]; revoke?: string; vanish?: number };
export type WaCall = Json & { op: string; session: number; when: number };

export const ME = "61400000001@s.whatsapp.net";
export const ROSA = "61400000002@s.whatsapp.net";
export const TOM = "61400000003@s.whatsapp.net";
/** Someone in the group whose number WhatsApp doesn't give. */
export const HIDDEN = "555000111@lid";
export const NEWCOMER = "61400000009@s.whatsapp.net";
export const FAMILY = "120363000000000001@g.us";

/** What's received is named by this: WhatsApp never uses a name twice, whichever device it's for. */
let n = 0;

/** `phone`: another stand-in for a device of the same phone, with the same history. */
export async function startFakeWhatsApp(phone?: { history: Json }) {
  /** What happens, by session (one per time a phone is linked), in order. */
  const events = new Map<number, Json[]>();
  /** How many of them the app has stored. */
  const taken = new Map<number, number>();
  /** Where the app's own count starts: it restarts with the app, and nothing comes twice. */
  const base = new Map<number, number>();
  let restarts = 0;
  const calls: WaCall[] = [];
  /** Everything the app tried to send, with whether it got through: `id` and all. */
  const tried: WaCall[] = [];
  let fail: RegExp | null = null;
  let refuse: ((c: WaCall) => string | null) | null = null;

  const answer = (c: WaCall): Json => {
    if (c.op === "group") return { subject: c.id === FAMILY ? "Family" : `Group ${c.id.slice(-6, -5)}`, people: [ME, ROSA, TOM] };
    if (c.op === "lookUp") return { id: c.number === NEWCOMER.split("@")[0] ? NEWCOMER : null };
    if (c.op === "download") return { data: c.id.startsWith("gone") ? null : PIXEL_PNG };
    return {};
  };

  const server = createServer(async (req, res) => {
    const url = new URL(req.url!, "http://x");
    const reply = (status: number, body: unknown) => res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
    if (url.pathname === "/events") {
      const [session, after] = ["session", "after"].map((k) => Number(url.searchParams.get(k)));
      if (!events.has(session)) events.set(session, []);
      const list = events.get(session)!;
      if (after === 0 && (taken.get(session) ?? 0) > (base.get(session) ?? 0)) {
        base.set(session, list.length);
        restarts++;
      }
      const at = (base.get(session) ?? 0) + after;
      taken.set(session, at);
      return reply(200, list.slice(at));
    }
    let body = "";
    for await (const chunk of req) body += chunk;
    const call = { ...(JSON.parse(body) as WaCall), when: Date.now() };
    tried.push(call);
    if (fail?.test(call.op)) return reply(500, {});
    // Handed over without a hitch, and then turned down.
    const refused = refuse?.(call);
    if (refused) return reply(200, { refused });
    calls.push(call);
    reply(200, answer(call));
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));

  const until = async (what: string, ok: () => boolean) => {
    const deadline = Date.now() + 15_000;
    while (!ok()) {
      if (Date.now() > deadline) throw new Error(`the app never ${what}`);
      await new Promise((r) => setTimeout(r, 25));
    }
  };

  const history = phone?.history ?? past();

  const fake = {
    history,
    url: `http://127.0.0.1:${(server.address() as { port: number }).port}`,
    calls,
    tried,
    /** WhatsApp refuses what this gives a code for. */
    set refuse(which: ((c: WaCall) => string | null) | null) {
      refuse = which;
    },
    /** Calls to these fail. */
    set fail(ops: RegExp | null) {
      fail = ops;
    },
    of: (op: string) => calls.filter((c) => c.op === op),
    /** The session last asked about: the phone being linked, or linked. */
    session: () => Math.max(0, ...events.keys()),
    /** Whatever makes it start anew (a restart, a new connection), it's connected after that. */
    async reconnect(start: () => unknown) {
      const before = restarts;
      await start();
      await until("came back", () => restarts > before);
      await fake.happen({ type: "connected" });
    },
    linking: (after = 0) => until("asked for a code", () => fake.session() > after),
    /** Something happens, and the app has it stored. */
    async happen(...what: Json[]) {
      const session = fake.session();
      const list = events.get(session)!;
      list.push(...what);
      const all = list.length;
      await until("took what happened", () => taken.get(session)! >= all);
    },
    /** Something that ends the link: the app stops asking, so there's no waiting for it here. */
    end(what: Json) {
      events.get(fake.session())!.push(what);
    },
    /** Someone writes. */
    async receive(chat: string, text: string, more: Partial<WaMessage> = {}): Promise<string> {
      const id = more.id ?? `IN${++n}`;
      await fake.happen({ type: "messages", messages: [{ chat, id, at: Math.floor(Date.now() / 1000), text, ...more }] });
      return id;
    },
    /** The phone scans the code and sends what it has. */
    async link() {
      await fake.happen({ type: "linked", pn: ME, lid: "900@lid" }, { type: "connected" }, history, { type: "contact", id: ROSA, name: "Rosa Diaz", lid: "777@lid" });
    },
    close: () => new Promise<void>((done) => (server.closeAllConnections(), server.close(() => done()))),
  };
  return fake;
}

/** The history a phone sends when it's linked. */
function past(): Json {
  const at = (minutes: number) => Math.floor(Date.now() / 1000) - minutes * 60;
  return {
    type: "history",
    progress: 100,
    pushNames: { [TOM]: "Tommy" },
    chats: [
      {
        id: ROSA,
        unread: 1,
        messages: [
          { id: "R1", at: at(60 * 24 * 40), text: "Happy birthday!" },
          { id: "R2", at: at(50), fromMe: true, text: "Are you *coming* on Sunday?" },
          { id: "R3", at: at(45), text: "The timetable", document: "Trains.pdf" },
          { id: "R4", at: at(44), text: "And the view", image: [640, 480] },
          { id: "R5", at: at(20), text: "See you at noon" },
        ],
      },
      {
        id: FAMILY,
        name: "Family",
        people: [ME, ROSA, TOM],
        messages: [
          { id: "F1", at: at(300), from: TOM, text: "Who has the keys?" },
          { id: "F2", at: at(290), from: ROSA, text: "@61400000001 does", mentions: [ME], quote: { id: "F1", from: TOM, text: "Who has the keys?" } },
          { id: "F3", at: at(280), from: HIDDEN, pushName: "Aunt May", text: "Good <b>morning</b>" },
        ],
      },
      { id: "61400000004@s.whatsapp.net", archived: true, messages: [{ id: "A1", at: at(9000), text: "Old business" }] },
    ],
  };
}
