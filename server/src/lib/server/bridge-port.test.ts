// The bridge's own port, over real connections.
import fs from "node:fs";
import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { LIMITS } from "#lib/protocol.js";
import { listenForBridges } from "./bridge-port.js";
import { openDb } from "./db.js";
import { createService, type Auth, type Service } from "./service.js";

const MIGRATIONS = fileURLToPath(new URL("../../../drizzle", import.meta.url));
const examples = JSON.parse(fs.readFileSync(fileURLToPath(new URL("../../../protocol-fixtures/examples.json", import.meta.url)), "utf8"));

let svc: Service;
let pc: Auth;
let token: string;
let server: Server;
let url: string;

beforeEach(async () => {
  vi.spyOn(console, "log").mockImplementation(() => {});
  const config = { databasePath: ":memory:", migrationsDir: MIGRATIONS, allowRegister: [{ kind: "anyone" as const }], clientIds: { microsoft: [], google: [] }, discoveryUrls: { microsoft: "", google: "" }, bridgePort: 1, bridgeHost: null };
  svc = createService(openDb(":memory:", MIGRATIONS), async (_, t) => ({ provider: "microsoft", subject: t, email: null, tenant: null }), config);
  pc = svc.authenticate(`Bearer ${(await svc.register({ provider: "microsoft", idToken: "priya", deviceName: "Desk", wrappedKey: "AA", kdfParams: {} })).deviceToken}`);
  token = svc.bridging.create(pc).token;
  server = listenForBridges(() => svc, 0);
  await new Promise((r) => server.once("listening", r));
  url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});
afterEach(() => {
  server.close();
  server.closeAllConnections();
});

const call = (method: string, path: string, body?: unknown, as: string | null = token) =>
  fetch(url + path, {
    method,
    headers: { "content-type": "application/json", ...(as && { authorization: `Bearer ${as}` }) },
    body: body === undefined ? undefined : body instanceof Uint8Array ? new Uint8Array(body) : JSON.stringify(body),
  });

test("a bridge writes its log, its pictures and its answers", async () => {
  expect(await (await call("GET", "/v1/health", undefined, null)).json()).toEqual(examples["bridge.health.response"]);
  const added = await call("PUT", "/v1/bridge/logs/log1", examples["logs.append.request"]);
  expect([added.status, await added.json()]).toEqual([200, examples["logs.append.response"]]);
  expect(svc.bridging.logs(pc)).toHaveLength(1);
  expect(await (await call("GET", "/v1/bridge/logs")).json()).toEqual(examples["bridge.logs.response"]);

  const picture = new Uint8Array(LIMITS.piece).map((_, i) => i % 256);
  expect((await call("PUT", "/v1/bridge/files/pic/0?log=log1", picture)).status).toBe(204);
  const back = await call("GET", "/v1/bridge/files/pic/0");
  expect(back.headers.get("content-type")).toBe("application/octet-stream");
  expect(Buffer.from(await back.arrayBuffer()).equals(Buffer.from(picture))).toBe(true);
  expect(svc.bridging.piece(pc, "pic", 0).length).toBe(LIMITS.piece);
  expect((await call("PUT", "/v1/bridge/files/tmp/0", picture)).status).toBe(204);
  expect((await call("DELETE", "/v1/bridge/files/tmp")).status).toBe(204);
  expect((await call("GET", "/v1/bridge/files/tmp/0")).status).toBe(404);

  expect((await call("POST", "/v1/bridge/say", examples["bridge.say.request"])).status).toBe(204);
  const next = await (await call("POST", "/v1/bridge/token")).json();
  expect(next.token).toMatch(/^pmd_/);
  expect((await call("GET", "/v1/bridge/files/pic/0", undefined, next.token)).status).toBe(200);
  expect((await call("GET", "/v1/bridge/files/pic/0")).status).toBe(401);
});

test("the stream is open at once, says what PCs say, and hanging up is noticed", async () => {
  const errors = vi.spyOn(console, "error").mockImplementation(() => {});
  const stop = new AbortController();
  const res = await fetch(`${url}/v1/bridge/live`, { headers: { authorization: `Bearer ${token}` }, signal: stop.signal });
  expect(res.headers.get("content-type")).toBe("text/event-stream");
  const reader = res.body!.getReader();
  const read = async () => new TextDecoder().decode((await reader.read()).value);
  expect(await read()).toContain('"ready"');
  const [{ id, devices }] = svc.bridging.list(pc);
  expect(devices[0].connected).toBe(true);
  svc.bridging.sayToBridge(pc, id, "hi");
  expect(await read()).toContain('"word":"hi"');
  stop.abort();
  await vi.waitFor(() => expect(svc.bridging.list(pc)[0].devices[0].connected).toBe(false));
  // Stopping the server ends the stream, or it would hold that up.
  const again = await fetch(`${url}/v1/bridge/live`, { headers: { authorization: `Bearer ${token}` } });
  svc.stopListening();
  expect(await again.text()).toContain('"ready"');
  expect(errors).not.toHaveBeenCalled();
});

test("the port can be on one address only", async () => {
  const local = listenForBridges(() => svc, 0, "127.0.0.1");
  await new Promise((r) => local.once("listening", r));
  expect((local.address() as AddressInfo).address).toBe("127.0.0.1");
  local.close();
});

test("nobody gets in without a bridge's token, and there's nothing else here", async () => {
  const desk = (await svc.signIn({ provider: "microsoft", idToken: "priya", deviceName: "Laptop" })).deviceToken;
  for (const as of [null, desk, "pmd_nope"]) {
    for (const [method, path] of [["POST", "/v1/bridge/token"], ["GET", "/v1/bridge/live"], ["GET", "/v1/bridge/logs"], ["PUT", "/v1/bridge/logs/log1"], ["GET", "/v1/bridge/files/pic/0"], ["GET", "/v1/items"]]) {
      expect((await call(method, path, method === "PUT" ? {} : undefined, as)).status, `${method} ${path}`).toBe(401);
    }
  }
  for (const [method, path] of [["GET", "/v1/items"], ["GET", "/v1/devices"], ["GET", "/v1/bridges"], ["GET", "/v1/logs/log1"], ["GET", "/"], ["GET", "/v1/bridge/logs/log1"], ["POST", "/v1/bridge/say/x"]]) {
    expect((await call(method, path, method === "POST" ? {} : undefined)).status, `${method} ${path}`).toBe(404);
  }
  const refused = await call("PUT", "/v1/bridge/logs/log1", { entries: [] });
  expect([refused.status, (await refused.json()).error]).toEqual([400, "bad_request"]);
  expect((await call("PUT", "/v1/bridge/logs/a%20b", examples["logs.append.request"])).status).toBe(400);
  await call("PUT", "/v1/bridge/logs/log1", examples["logs.append.request"]);
  const behind = await call("PUT", "/v1/bridge/logs/log1", { entries: [{ seq: 5, blob: "AA" }], hello: "h" });
  expect([behind.status, await behind.json()]).toEqual([409, examples["logs.behind.response"]]);
  // Too much is turned down without being kept in memory.
  const big = await call("PUT", "/v1/bridge/files/pic/0", new Uint8Array(5 * 1024 * 1024)).then((r) => r.status, () => "hung up");
  expect([413, "hung up"]).toContain(big);
});
