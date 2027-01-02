// The chat bridge's side of the server, between two PCs and a bridge, and somebody else with a
// bridge of their own. What's in the records is for bridge/protocol's tests.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import Database from "better-sqlite3";
import { beforeEach, expect, test, vi } from "vitest";
import { LIMITS, parseAppendRequest, parsePiece, parseRemoveRequest, type AppendRequest, type NewBridge } from "#lib/protocol.js";
import type { BridgeAuth } from "./bridging.js";
import type { Config } from "./config.js";
import { openDb } from "./db.js";
import { createService, type Auth, type Service } from "./service.js";

const MIGRATIONS = fileURLToPath(new URL("../../../drizzle", import.meta.url));
const config: Config = { databasePath: ":memory:", migrationsDir: MIGRATIONS, allowRegister: [{ kind: "anyone" }], clientIds: { microsoft: [], google: [] }, discoveryUrls: { microsoft: "", google: "" }, bridgePort: 3001, bridgeHost: null };

let clock: number;
let svc: Service;
let desk: Auth, laptop: Auth, stranger: Auth;
let made: NewBridge;
let bridge: BridgeAuth, strange: BridgeAuth;

const b = () => svc.bridging;
const bridgeAuth = (token: string) => b().authenticate(`Bearer ${token}`);
const fails = (fn: () => unknown, status: number, code: string) => expect(fn).toThrow(expect.objectContaining({ status, code }));

let db: ReturnType<typeof openDb>;
async function start(file = ":memory:") {
  clock = Date.parse("2027-01-02T00:00:00Z");
  db = openDb(file, MIGRATIONS);
  svc = createService(db, async (_, t) => ({ provider: "microsoft", subject: t, email: null, tenant: null }), config, () => clock);
  const key = { wrappedKey: "AA", kdfParams: {} };
  const pc = async (who: string, deviceName: string, first = false) => {
    const req = { provider: "microsoft" as const, idToken: who, deviceName };
    const s = first ? await svc.register({ ...req, ...key }) : await svc.signIn(req);
    return svc.authenticate(`Bearer ${s.deviceToken}`);
  };
  desk = await pc("priya", "Desk", true);
  laptop = await pc("priya", "Laptop");
  stranger = await pc("sam", "Desk", true);
  made = b().create(desk);
  bridge = bridgeAuth(made.token);
  strange = bridgeAuth(b().create(stranger).token);
}

beforeEach(async () => {
  vi.spyOn(console, "log").mockImplementation(() => {});
  await start();
});

const from = (seq: number, blobs: string[], more: Partial<AppendRequest> = {}): AppendRequest => ({ entries: blobs.map((blob, i) => ({ seq: seq + i, blob })), hello: "hello", bridge: null, gap: false, ...more });
const all = (log = "log1", who = desk) => b().read(who, log, 0, 1000).entries.map((e) => `${e.seq}${e.removed ? "-" : "="}${e.blob}`);

/** What a stream has said, apart from the greeting. */
function listen(stream: ReadableStream<Uint8Array>) {
  const r = stream.getReader();
  let reading: ReturnType<typeof r.read> | null = null;
  const said = async () => {
    const out: Record<string, unknown>[] = [];
    for (;;) {
      const next = await Promise.race([(reading ??= r.read()), new Promise<null>((done) => setImmediate(() => done(null)))]);
      if (!next) return out;
      reading = null;
      if (next.done) return [...out, { type: "over" }];
      for (const [, data] of new TextDecoder().decode(next.value).matchAll(/^data: (.+)$/gm)) out.push(JSON.parse(data));
    }
  };
  return { heard: async () => (await said()).filter((e) => e.type !== "gap" && e.type !== "ready"), cancel: () => r.cancel() };
}

test("a bridge is no PC, and a PC no bridge", async () => {
  const s = await svc.signIn({ provider: "microsoft", idToken: "priya", deviceName: "Third" });
  fails(() => svc.authenticate(`Bearer ${made.token}`), 401, "unauthorized");
  fails(() => bridgeAuth(s.deviceToken), 401, "unauthorized");
  fails(() => bridgeAuth("pmd_nope"), 401, "unauthorized");
  fails(() => b().authenticate(null), 401, "unauthorized");
  expect(bridge).toMatchObject({ userId: desk.userId, bridge: made.id });
  // It isn't among the PCs that settings sync shows, but is signed out in the same way.
  expect(svc.listDevices(desk).map((d) => d.name)).toEqual(["Desk", "Laptop", "Third"]);
  svc.revokeDevice(laptop, made.deviceId);
  fails(() => bridgeAuth(made.token), 401, "device_revoked");
});

test("without BRIDGE_PORT nobody can make one", () => {
  const off = createService(openDb(":memory:", MIGRATIONS), async () => ({ provider: "microsoft", subject: "", email: null, tenant: null }), { ...config, bridgePort: null });
  fails(() => off.bridging.create(desk), 404, "bridges_off");
  fails(() => off.bridging.addContainer(desk, made.id), 404, "bridges_off");
});

test("a new token ends the one before when it's used, and not earlier", () => {
  const next = b().renewToken(bridge).token;
  expect(bridgeAuth(made.token)).toEqual(bridge);
  // The bridge was stopped before it had saved that, and asks again.
  const again = b().renewToken(bridgeAuth(made.token)).token;
  fails(() => bridgeAuth(next), 401, "unauthorized");
  expect(bridgeAuth(again)).toEqual(bridge);
  fails(() => bridgeAuth(made.token), 401, "unauthorized");
  expect(bridgeAuth(again)).toEqual(bridge);
});

test("a bridge that's paired again is another container, and the one before goes on meanwhile", () => {
  const second = b().addContainer(laptop, made.id);
  expect(bridgeAuth(second.token).bridge).toBe(made.id);
  expect(bridgeAuth(made.token)).toEqual(bridge);
  expect(b().list(desk)[0].devices.map((d) => d.id)).toEqual([made.deviceId, second.deviceId]);
  svc.revokeDevice(desk, made.deviceId);
  expect(b().list(desk)[0].devices.map((d) => d.id)).toEqual([second.deviceId]);
  for (let i = 1; i < LIMITS.bridgeDevices; i++) b().addContainer(desk, made.id);
  fails(() => b().addContainer(desk, made.id), 413, "too_many_devices");
});

test("the chat keys are only replaced by ones made from them", async () => {
  const [d, l] = [listen(svc.listen(desk, null)), listen(svc.listen(laptop, null))];
  expect(b().list(desk)).toMatchObject([{ id: made.id, keys: null, version: 0 }]);
  const first = b().setKeys(desk, made.id, { keys: "AA", version: 0 }).version;
  expect(b().setKeys(laptop, made.id, { keys: "BB", version: 0 })).toEqual({ status: "conflict", version: first, keys: "AA" });
  const second = b().setKeys(laptop, made.id, { keys: "BB", version: first }).version;
  // No version comes twice, also not after an older copy of the database was put back.
  expect([0, first, first + 1]).not.toContain(second);
  expect(b().list(desk)).toMatchObject([{ keys: "BB", version: second }]);
  // The other PC hears, and not the one that did it.
  expect(await d.heard()).toEqual([{ type: "keys", bridge: made.id, version: second }]);
  expect(await l.heard()).toEqual([{ type: "keys", bridge: made.id, version: first }]);
});

test("records are added one after another, and sending them again is fine", async () => {
  const d = listen(svc.listen(desk, null));
  const s = listen(svc.listen(stranger, null));
  expect(b().append(bridge, "log1", from(1, ["a", "b"]))).toEqual({ head: 2 });
  expect(b().append(bridge, "log1", from(1, ["a", "b"]))).toEqual({ head: 2 });
  expect(b().append(bridge, "log1", from(2, ["b", "c"]))).toEqual({ head: 3 });
  expect(all()).toEqual(["1=a", "2=b", "3=c"]);
  expect(await d.heard()).toEqual([2, 2, 3].map((seq) => ({ type: "log", log: "log1", seq })));
  expect(await s.heard()).toEqual([]);

  // Another one with a number that's taken: nothing of the request is stored.
  fails(() => b().append(bridge, "log1", from(3, ["X", "d"])), 409, "different");
  expect(all()).toEqual(["1=a", "2=b", "3=c"]);
  expect(b().logs(laptop)).toEqual([{ id: "log1", bridge: made.id, device: made.deviceId, writer: "bridge", hello: "hello", head: 3 }]);
});

test("records the server has lost are only skipped when the writer says so", () => {
  b().append(bridge, "log1", from(1, ["a"]));
  expect(() => b().append(bridge, "log1", from(4, ["d"]))).toThrow(expect.objectContaining({ status: 409, code: "behind", more: { head: 1 } }));
  expect(b().append(bridge, "log1", from(4, ["d"], { gap: true }))).toEqual({ head: 4 });
  expect(all()).toEqual(["1=a", "4=d"]);
  fails(() => b().append(bridge, "log1", from(2, ["b"])), 409, "different");
  // A server that was put back from before a log began has lost all of it.
  fails(() => b().append(bridge, "log2", from(3, ["c"])), 409, "behind");
  expect(b().logs(desk)).toHaveLength(1);
  expect(b().append(bridge, "log2", from(3, ["c"], { gap: true }))).toEqual({ head: 3 });
  expect(b().logs(desk)[1]).toMatchObject({ id: "log2", hello: "hello", head: 3 });
});

test("everybody adds to their own logs and nobody else's", () => {
  b().append(bridge, "log1", from(1, ["a"]));
  b().append(desk, "mine", from(1, ["old"], { bridge: made.id }));
  expect(b().logs(desk).find((l) => l.id === "mine")).toEqual({ id: "mine", bridge: made.id, device: desk.deviceId, writer: "pc", hello: null, head: 1 });
  fails(() => b().append(desk, "log1", from(2, ["x"])), 403, "not_yours");
  fails(() => b().append(bridge, "mine", from(2, ["x"])), 403, "not_yours");
  const other = bridgeAuth(b().create(desk).token);
  fails(() => b().append(other, "log1", from(2, ["x"])), 403, "not_yours");
  fails(() => b().append(desk, "new", from(1, ["x"])), 400, "bad_request");
  fails(() => b().append(bridge, "new", from(1, ["x"], { hello: null })), 400, "bad_request");
  fails(() => b().append(stranger, "new", from(1, ["x"], { bridge: made.id })), 404, "not_found");

  // The same id at somebody else's is another log.
  b().append(strange, "log1", from(1, ["theirs"]));
  expect([all(), all("log1", stranger)]).toEqual([["1=a"], ["1=theirs"]]);
  fails(() => b().read(stranger, "mine", 0, 10), 404, "not_found");
});

test("a container that was replaced can't touch the log of the one after it", () => {
  const second = bridgeAuth(b().addContainer(desk, made.id).token);
  b().append(second, "log2", from(1, ["a"]));
  fails(() => b().append(bridge, "log2", from(2, ["x"])), 403, "not_yours");
  fails(() => b().putPiece(bridge, "x", 0, Buffer.from("x"), "log2"), 403, "not_yours");
  b().append(bridge, "log1", from(1, ["old"]));
  expect(b().append(second, "log2", from(2, ["b"]))).toEqual({ head: 2 });
  // Each sees how far its own go, and nobody else's.
  expect([b().heads(second), b().heads(bridge), b().heads(strange)]).toEqual([[{ id: "log2", head: 2 }], [{ id: "log1", head: 1 }], []]);
});

test("a page ends at the limit, or before it gets too big", () => {
  b().append(bridge, "log1", from(1, ["a", "b", "c"]));
  expect(b().read(desk, "log1", 1, 1)).toEqual({ entries: [{ seq: 2, removed: false, blob: "b" }], head: 3, more: true });
  expect(b().read(desk, "log1", 2, 1)).toMatchObject({ head: 3, more: false });
  expect(b().read(desk, "log1", 3, 1)).toEqual({ entries: [], head: 3, more: false });
  const big = "x".repeat(LIMITS.record);
  b().append(bridge, "big", from(1, Array.from({ length: 15 }, () => big)));
  const page = b().read(desk, "big", 0, 1000);
  expect([page.entries.length, page.more]).toEqual([LIMITS.logPage / LIMITS.record, true]);
});

test("a removed record leaves a proof, and the bridge sending it again doesn't bring it back", () => {
  b().append(bridge, "log1", from(1, ["a", "b", "c"]));
  b().removeRecords(desk, "log1", { entries: [{ seq: 2, blob: "proof" }, { seq: 9, blob: "proof" }], files: [] });
  expect(all()).toEqual(["1=a", "2-proof", "3=c"]);
  b().removeRecords(laptop, "log1", { entries: [{ seq: 2, blob: "another" }], files: [] });
  expect(b().append(bridge, "log1", from(2, ["b", "c", "d"]))).toEqual({ head: 4 });
  expect(all()).toEqual(["1=a", "2-proof", "3=c", "4=d"]);
  fails(() => b().removeRecords(stranger, "log1", { entries: [{ seq: 1, blob: "proof" }], files: [] }), 404, "not_found");
});

test("a picture that was removed stays away when it's sent again", () => {
  b().append(bridge, "log1", from(1, ["a"]));
  b().putPiece(bridge, "pic", 0, Buffer.from("one"), "log1");
  b().putPiece(bridge, "other", 0, Buffer.from("two"), "log1");
  b().removeRecords(desk, "log1", { entries: [{ seq: 1, blob: "proof" }], files: ["pic"] });
  // The bridge didn't hear that it had arrived. To it, all's well.
  b().putPiece(bridge, "pic", 0, Buffer.from("one"), "log1");
  fails(() => b().piece(desk, "pic", 0), 404, "not_found");
  expect(b().piece(desk, "other", 0).toString()).toBe("two");
});

test("what was removed is gone from the database's files", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "peetmail-sync-"));
  try {
    const file = path.join(dir, "sync.db");
    await start(file);
    const here = (text: string) => fs.readdirSync(dir).some((f) => fs.readFileSync(path.join(dir, f)).includes(text));
    const picture = Buffer.from("PICTURE".repeat(2000));
    b().append(bridge, "log1", from(1, ["SECRET".repeat(2000), "KEPT".repeat(2000)]));
    b().putPiece(bridge, "pic", 0, picture, "log1");
    b().append(bridge, "log1", from(3, ["c"]));
    expect([here("SECRETSECRET"), here("PICTUREPICTURE"), here("KEPTKEPT")]).toEqual([true, true, true]);
    b().removeRecords(desk, "log1", { entries: [{ seq: 1, blob: "proof" }], files: ["pic"] });
    expect([here("SECRETSECRET"), here("PICTUREPICTURE"), here("KEPTKEPT")]).toEqual([false, false, true]);
    b().putPiece(desk, "up", 0, picture, null);
    b().deleteFile(bridge, "up");
    expect(here("PICTUREPICTURE")).toBe(false);
    b().putPiece(desk, "up", 0, picture, null);
    clock += LIMITS.fileMs;
    b().sweep();
    expect(here("PICTUREPICTURE")).toBe(false);

    // While something else is reading, a backup say, it can't be done at once.
    const backup = new Database(file, { readonly: true });
    backup.exec("BEGIN");
    backup.prepare("SELECT count(*) FROM records").get();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const began = performance.now();
    b().remove(desk, made.id);
    expect(performance.now() - began, "nobody waits for it").toBeLessThan(1000);
    backup.close();
    vi.advanceTimersByTime(2000);
    vi.useRealTimers();
    expect(here("KEPTKEPT")).toBe(false);
    b().append(strange, "log1", from(1, ["THEIRS".repeat(2000)]));
    svc.deleteUser(stranger);
    expect(here("THEIRSTHEIRS")).toBe(false);
  } finally {
    // Windows doesn't delete a file that's open.
    db.$client.close();
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
  }
});

test("what the two sides say is passed on to who it's for, and kept for nobody", async () => {
  fails(() => b().sayToBridge(desk, made.id, "hi"), 503, "bridge_away");
  const [d, l, s] = [desk, laptop, stranger].map((who) => listen(svc.listen(who, null)));
  const m = listen(b().listen(bridge));
  const other = listen(b().listen(strange));
  const second = listen(b().listen(bridgeAuth(b().create(desk).token)));
  for (const pc of [d, l]) await pc.heard();
  expect(b().list(desk)[0].devices).toMatchObject([{ id: made.deviceId, connected: true }]);
  b().sayToBridge(laptop, made.id, "ask");
  expect(await m.heard()).toEqual([{ type: "say", from: laptop.deviceId, name: "Laptop", word: "ask" }]);
  b().sayToPcs(bridge, { to: laptop.deviceId, word: "one" });
  b().sayToPcs(bridge, { to: null, word: "all" });
  b().sayToPcs(bridge, { to: stranger.deviceId, word: "nobody" });
  const word = (word: string) => ({ type: "say", bridge: made.id, device: made.deviceId, word });
  expect(await d.heard()).toEqual([word("all")]);
  expect(await l.heard()).toEqual([word("one"), word("all")]);
  expect(await s.heard()).toMatchObject([{ type: "bridge", connected: true }]);
  expect([await other.heard(), await second.heard()]).toEqual([[], []]);
  fails(() => b().sayToBridge(stranger, made.id, "hi"), 404, "not_found");

  // What a PC missed isn't said again, and the bridge hears nothing of Teams.
  const later = listen(svc.listen(desk, null));
  expect(await later.heard()).toEqual([]);
  svc.hook(desk, "h");
  await m.cancel();
  expect(await d.heard()).toEqual([{ type: "bridge", bridge: made.id, device: made.deviceId, connected: false }]);
  fails(() => b().sayToBridge(desk, made.id, "hi"), 503, "bridge_away");
});

test("the other PCs hear when there's another bridge, or one less", async () => {
  const [d, l] = [listen(svc.listen(desk, null)), listen(svc.listen(laptop, null))];
  const second = b().create(desk);
  b().remove(laptop, second.id);
  expect(await l.heard()).toEqual([{ type: "bridges" }]);
  expect(await d.heard()).toEqual([{ type: "bridges" }]);
});

test("what's confirmed is on the disk", () => {
  const db = openDb(":memory:", MIGRATIONS);
  expect(db.$client.pragma("synchronous", { simple: true })).toBe(2);
});

test("a bridge has one connection, and only with the token it has now", async () => {
  const pc = listen(svc.listen(desk, null));
  const [dead, now] = [listen(b().listen(bridge)), listen(b().listen(bridge))];
  // It never looked as if it had gone. Once it has, the dead one doesn't hide that.
  expect(await pc.heard()).toEqual([{ type: "bridge", bridge: made.id, device: made.deviceId, connected: true }]);
  expect(await dead.heard()).toEqual([{ type: "over" }]);
  b().sayToBridge(desk, made.id, "hi");
  expect(await now.heard()).toMatchObject([{ word: "hi" }]);
  const { token } = b().renewToken(bridge);
  expect(await now.heard()).toEqual([]);
  bridgeAuth(token);
  expect(await now.heard()).toEqual([{ type: "over" }]);
  fails(() => b().sayToBridge(desk, made.id, "hi"), 503, "bridge_away");
});

test("signing a bridge out, removing it or its user ends its connection", async () => {
  const second = b().addContainer(desk, made.id);
  const pc = listen(svc.listen(desk, null));
  const [one, two] = [made.token, second.token].map((t) => listen(b().listen(bridgeAuth(t))));
  const word = (device: number, connected: boolean) => ({ type: "bridge", bridge: made.id, device, connected });
  expect(await pc.heard()).toEqual([word(made.deviceId, true), word(second.deviceId, true)]);
  svc.revokeDevice(desk, made.deviceId);
  expect(await pc.heard()).toEqual([word(made.deviceId, false)]);
  expect([await one.heard(), await two.heard()]).toEqual([[{ type: "over" }], []]);
  b().append(bridgeAuth(second.token), "log1", from(1, ["a"]));
  fails(() => b().remove(stranger, made.id), 404, "not_found");
  b().remove(desk, made.id);
  expect(await two.heard()).toEqual([{ type: "over" }]);
  fails(() => bridgeAuth(second.token), 401, "unauthorized");
  expect([b().list(desk), b().logs(desk)]).toEqual([[], []]);
  const theirs = listen(b().listen(strange));
  svc.deleteUser(stranger);
  expect(await theirs.heard()).toEqual([{ type: "over" }]);
});

test("a file on its way is kept for an hour, and a log's pictures for as long as the log", () => {
  const [one, two] = [Buffer.from("one"), Buffer.from([0, 255, 1])];
  b().append(bridge, "log1", from(1, ["a"]));
  b().putPiece(desk, "up", 0, one, null);
  b().putPiece(desk, "up", 1, two, null);
  b().putPiece(bridge, "pic", 0, two, "log1");
  expect([b().piece(bridge, "up", 0), b().piece(bridge, "up", 1), b().piece(laptop, "pic", 0)]).toEqual([one, two, two]);
  // Sent again, as the answer got lost.
  b().putPiece(desk, "up", 0, two, null);
  expect(b().piece(bridge, "up", 0)).toEqual(two);
  fails(() => b().piece(bridge, "up", 2), 404, "not_found");
  fails(() => b().piece(stranger, "up", 0), 404, "not_found");
  fails(() => b().putPiece(desk, "pic", 1, one, null), 409, "different");
  fails(() => b().putPiece(desk, "x", 0, one, "log1"), 403, "not_yours");
  fails(() => b().putPiece(bridge, "x", 0, one, "nope"), 404, "not_found");

  b().deleteFile(bridge, "pic");
  expect(b().piece(laptop, "pic", 0)).toEqual(two);
  b().putPiece(bridge, "down", 0, one, null);
  b().deleteFile(laptop, "down");
  fails(() => b().piece(laptop, "down", 0), 404, "not_found");

  clock += LIMITS.fileMs;
  fails(() => b().piece(bridge, "up", 0), 404, "not_found");
  b().sweep();
  clock -= LIMITS.fileMs;
  fails(() => b().piece(bridge, "up", 0), 404, "not_found");
  expect(b().piece(laptop, "pic", 0)).toEqual(two);
});

test("requests that make no sense are refused", () => {
  const bad = (fn: () => unknown) => expect(fn).toThrow(expect.objectContaining({ status: 400 }));
  const entry = (seq: unknown, blob: unknown = "AA") => ({ seq, blob });
  for (const entries of [undefined, [], [entry(0)], [entry(1), entry(3)], [entry(2), entry(1)], [entry("1")], [entry(1, "")], [entry(1, "<b>")], [entry(1, "x".repeat(LIMITS.record + 1))]]) {
    bad(() => parseAppendRequest({ entries }));
  }
  bad(() => parseAppendRequest({ entries: Array.from({ length: LIMITS.records + 1 }, (_, i) => entry(i + 1)) }));
  bad(() => parseAppendRequest({ entries: [entry(1)], gap: "yes" }));
  bad(() => parseRemoveRequest({ entries: [entry(1, "x".repeat(LIMITS.proof + 1))] }));
  bad(() => parseRemoveRequest({ entries: [], files: [1] }));
  for (const n of ["-1", "1.5", "x", "", String(LIMITS.pieces), undefined]) bad(() => parsePiece(n));
  expect(parsePiece("39")).toBe(39);
});
