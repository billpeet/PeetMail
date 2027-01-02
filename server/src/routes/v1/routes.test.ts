// The routes end to end: real handlers, real id_tokens from a local issuer, a fresh database.
// Every response is checked against the shape of its example in protocol-fixtures/, which the
// Rust client tests against too.
import fs from "node:fs";
import { fileURLToPath } from "node:url";
import type { RequestEvent, RequestHandler } from "@sveltejs/kit";
import { afterAll, beforeAll, expect, test, vi } from "vitest";
import {
  parseAppendRequest,
  parseBridgeSayRequest,
  parseChatKeysRequest,
  parseHookRequest,
  parseKeyRequest,
  parseLinkRequest,
  parsePushRequest,
  parseRegisterRequest,
  parseSessionRequest,
  parseRemoveRequest,
  parseSayRequest,
} from "#lib/protocol.js";
import { resetService, service } from "#lib/server/http.js";
import { startIssuer, TEST_GOOGLE_APP, TEST_MS_APP, type Issuer } from "#lib/server/testing/issuer.js";
import { bridgeCall } from "#lib/server/bridge-port.js";
import * as bridges from "./bridges/+server.js";
import * as bridge_ from "./bridges/[id]/+server.js";
import * as containers from "./bridges/[id]/containers/+server.js";
import * as chatKeys from "./bridges/[id]/keys/+server.js";
import * as say from "./bridges/[id]/say/+server.js";
import * as devices from "./devices/+server.js";
import * as device_ from "./devices/[id]/+server.js";
import * as file from "./files/[id]/+server.js";
import * as piece from "./files/[id]/[n]/+server.js";
import * as health from "./health/+server.js";
import * as hooks from "./hooks/+server.js";
import * as hook from "./hooks/[id]/+server.js";
import * as identities from "./identities/+server.js";
import * as identity from "./identities/[id]/+server.js";
import * as items from "./items/+server.js";
import * as key from "./key/+server.js";
import * as live from "./live/+server.js";
import * as logs from "./logs/+server.js";
import * as log from "./logs/[id]/+server.js";
import * as removal from "./logs/[id]/remove/+server.js";
import * as session from "./session/+server.js";
import * as users from "./users/+server.js";
import * as me from "./users/me/+server.js";

const examples: Record<string, unknown> = JSON.parse(fs.readFileSync(fileURLToPath(new URL("../../../protocol-fixtures/examples.json", import.meta.url)), "utf8"));

let issuer: Issuer;

beforeAll(async () => {
  issuer = await startIssuer();
  Object.assign(process.env, {
    DATABASE_PATH: ":memory:",
    MIGRATIONS_DIR: fileURLToPath(new URL("../../../drizzle", import.meta.url)),
    ALLOW_REGISTER: "@fabrikam.io",
    MICROSOFT_CLIENT_IDS: TEST_MS_APP,
    GOOGLE_CLIENT_IDS: TEST_GOOGLE_APP,
    MICROSOFT_DISCOVERY_URL: issuer.discoveryUrls.microsoft,
    GOOGLE_DISCOVERY_URL: issuer.discoveryUrls.google,
  });
  resetService();
  vi.spyOn(console, "log").mockImplementation(() => {});
});
afterAll(() => issuer.close());

/** Calls a handler as SvelteKit would. */
async function call(handler: RequestHandler, init: { method?: string; path?: string; token?: string; body?: unknown; raw?: string; params?: Record<string, string> } = {}) {
  const url = new URL(init.path ?? "/v1/x", "http://sync.test");
  const headers = new Headers({ "content-type": "application/json" });
  if (init.token) headers.set("authorization", `Bearer ${init.token}`);
  const request = new Request(url, { method: init.method ?? "GET", headers, body: init.raw ?? (init.body === undefined ? undefined : JSON.stringify(init.body)) });
  const res = await handler({ request, url, params: init.params ?? {} } as unknown as RequestEvent);
  return { status: res.status, body: res.status === 204 ? undefined : await res.json() };
}

/** The same keys and value types, all the way down (arrays by their first element). */
function shape(v: unknown): unknown {
  if (Array.isArray(v)) return v.length ? [shape(v[0])] : [];
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).sort(([a], [b]) => a.localeCompare(b)).map(([k, x]) => [k, shape(x)]));
  return v === null ? "null" : typeof v;
}
const like = (actual: unknown, example: string) => expect(shape(actual)).toEqual(shape(examples[example]));

test("the example requests are accepted as they are", () => {
  expect(parseSessionRequest(examples["session.request"])).toEqual(examples["session.request"]);
  expect(parseRegisterRequest(examples["users.request"])).toEqual(examples["users.request"]);
  expect(parseLinkRequest(examples["identities.request"])).toEqual(examples["identities.request"]);
  expect(parsePushRequest(examples["items.push.request"])).toEqual(examples["items.push.request"]);
  expect(parseKeyRequest(examples["key.request"])).toEqual(examples["key.request"]);
  expect(parseHookRequest(examples["hooks.request"])).toEqual(examples["hooks.request"]);
  expect(parseChatKeysRequest(examples["bridges.keys.request"])).toEqual(examples["bridges.keys.request"]);
  expect(parseSayRequest(examples["bridges.say.request"])).toEqual(examples["bridges.say.request"]);
  expect(parseBridgeSayRequest(examples["bridge.say.request"])).toEqual(examples["bridge.say.request"]);
  expect(parseAppendRequest(examples["logs.append.request"])).toEqual(examples["logs.append.request"]);
  expect(parseRemoveRequest(examples["logs.remove.request"])).toEqual(examples["logs.remove.request"]);
});

test("a whole sync account's life over the routes", async () => {
  like((await call(health.GET)).body, "health.response");

  const microsoft = await issuer.microsoft({ preferred_username: "priya@fabrikam.io" });
  const signIn = { provider: "microsoft", idToken: microsoft, deviceName: "Desk PC" };
  const none = await call(session.POST, { method: "POST", body: signIn });
  expect(none.status).toBe(404);
  like(none.body, "error.response");

  const { wrappedKey, kdfParams } = examples["users.request"] as { wrappedKey: string; kdfParams: object };
  const reg = await call(users.POST, { method: "POST", body: { ...signIn, wrappedKey, kdfParams } });
  expect(reg.status).toBe(200);
  like(reg.body, "session.response");
  const token: string = reg.body.deviceToken;

  like((await call(identities.GET, { token })).body, "identities.response");
  const linked = await call(identities.POST, { method: "POST", token, body: { provider: "google", idToken: await issuer.google() } });
  like(linked.body, "identity.response");

  const pushed = await call(items.PUT, {
    method: "PUT",
    token,
    body: { items: [{ id: "p0Yj8sX2n4kQ", blob: "QQ", deleted: false, baseSeq: null }, { id: "Zr7Tq1mW9cLe", blob: "Qg", deleted: false, baseSeq: null }] },
  });
  const conflicted = await call(items.PUT, { method: "PUT", token, body: { items: [{ id: "Zr7Tq1mW9cLe", blob: "Qw", deleted: true, baseSeq: 0 }] } });
  like({ results: [pushed.body.results[0], conflicted.body.results[0]] }, "items.push.response");

  const pulled = await call(items.GET, { path: "/v1/items?since=1&limit=5", token });
  like(pulled.body, "items.pull.response");
  expect(pulled.body.items.map((i: { id: string }) => i.id)).toEqual(["Zr7Tq1mW9cLe"]);

  const laptop = await call(session.POST, { method: "POST", body: { ...signIn, deviceName: "Laptop" } });
  const list = await call(devices.GET, { token });
  like(list.body, "devices.response");
  expect(list.body).toHaveLength(2);

  expect((await call(key.PUT, { method: "PUT", token, body: examples["key.request"] })).status).toBe(204);
  expect((await call(device_.DELETE, { method: "DELETE", token, params: { id: String(laptop.body.deviceId) } })).status).toBe(204);
  expect((await call(devices.GET, { token: laptop.body.deviceToken })).body.error).toBe("device_revoked");
  expect((await call(identity.DELETE, { method: "DELETE", token, params: { id: String(linked.body.id) } })).status).toBe(204);

  expect((await call(me.DELETE, { method: "DELETE", token })).status).toBe(204);
  expect((await call(devices.GET, { token })).status).toBe(401);
});

/** Calls a handler that doesn't answer in JSON. */
async function raw(handler: RequestHandler, path: string, init: RequestInit & { params?: Record<string, string> } = {}): Promise<Response> {
  const url = new URL(path, "http://sync.test");
  return handler({ request: new Request(url, init), url, params: init.params ?? {} } as unknown as RequestEvent) as Promise<Response>;
}

test("Microsoft's calls to a hook reach the user's devices, and nobody else can make one", async () => {
  const device = async (oid: string, name: string) => {
    const signIn = { provider: "microsoft", idToken: await issuer.microsoft({ oid, preferred_username: `${oid}@fabrikam.io` }), deviceName: name };
    const known = await call(session.POST, { method: "POST", body: signIn });
    return (known.status === 200 ? known : await call(users.POST, { method: "POST", body: { ...signIn, wrappedKey: "AA", kdfParams: {} } })).body as { deviceId: number; deviceToken: string };
  };
  const [desk, laptop, stranger] = [await device("live1", "Desk"), await device("live1", "Laptop"), await device("live2", "Desk")];
  const open = async (token: string, lastId?: string) => {
    const res = await raw(live.GET, "/v1/live", { headers: { authorization: `Bearer ${token}`, ...(lastId && { "last-event-id": lastId }) } });
    expect(res.headers.get("content-type")).toBe("text/event-stream");
    const reader = res.body!.getReader();
    return async () => {
      const { value, done } = await reader.read();
      return done ? null : new TextDecoder().decode(value);
    };
  };
  const events = (text: string | null) => [...(text ?? "").matchAll(/^data: (.+)$/gm)].map((m) => JSON.parse(m[1]));

  // One hook per name, whichever device asks.
  const made = await call(hooks.POST, { method: "POST", token: desk.deviceToken, body: examples["hooks.request"] });
  like(made.body, "hook.response");
  expect((await call(hooks.POST, { method: "POST", token: laptop.deviceToken, body: examples["hooks.request"] })).body).toEqual(made.body);
  expect((await call(hooks.POST, { method: "POST", token: stranger.deviceToken, body: examples["hooks.request"] })).body.id).not.toBe(made.body.id);
  expect((await call(hooks.POST, { method: "POST", body: examples["hooks.request"] })).status).toBe(401);
  const { id, secret } = made.body as { id: string; secret: string };

  // The handshake: the token back, decoded, as plain text (never as a page).
  const shake = await raw(hook.POST, `/v1/hooks/${id}?validationToken=Validation%3a+%3Cb%3Ehi%3C%2Fb%3E`, { method: "POST", params: { id } });
  expect([shake.status, shake.headers.get("content-type"), await shake.text()]).toEqual([200, "text/plain; charset=utf-8", "Validation: <b>hi</b>"]);
  expect((await raw(hook.POST, "/v1/hooks/other?validationToken=x", { method: "POST", params: { id: "other" } })).status).toBe(404);

  const [onDesk, onStranger] = [await open(desk.deviceToken), await open(stranger.deviceToken)];
  const hello = events(await onDesk());
  await onStranger();
  const resource = "chats('19:sam@unq.gbl.spaces')/messages('1796083200000')";
  const notice = { subscriptionId: "s", changeType: "created", tenantId: "t", clientState: secret, resource, resourceData: { id: "1796083200000" } };
  const tell = (value: unknown[], to = id) => raw(hook.POST, `/v1/hooks/${to}`, { method: "POST", params: { id: to }, body: JSON.stringify({ value }) });
  // Without the secret it's answered, and goes nowhere.
  expect((await tell([{ ...notice, clientState: "guess", resource: "chats('x')/messages('1')" }, { ...notice, clientState: undefined }, notice])).status).toBe(202);
  const change = await onDesk();
  await tell([{ subscriptionId: "s", clientState: secret, lifecycleEvent: "reauthorizationRequired" }]);
  const said = [...hello, ...events(change), ...events(await onDesk())];
  expect(said).toEqual(examples["live.events"]);
  expect((await tell([notice], "other")).status).toBe(404);
  expect((await tell([{ clientState: secret, changeType: "created", resource: "x".repeat(5000) }])).status).toBe(400);

  // Coming back after the change, the laptop hears only what followed it.
  const lastId = change!.match(/^id: (.+)$/m)![1];
  const onLaptop = await open(laptop.deviceToken, lastId);
  expect(events(await onLaptop()).map((e) => e.type)).toEqual(["renew", "ready"]);

  // One device giving the hook up tells the rest to make another. A stranger can't.
  expect((await call(hook.DELETE, { method: "DELETE", token: stranger.deviceToken, params: { id } })).status).toBe(404);
  expect((await call(hook.DELETE, { method: "DELETE", token: desk.deviceToken, params: { id } })).status).toBe(204);
  expect(events(await onLaptop())).toEqual([{ type: "renew", hook: "Vb3nQ0sTzYk1" }]);
  expect((await tell([notice])).status).toBe(404);

  // Signed out, a device stops hearing at once.
  await call(device_.DELETE, { method: "DELETE", token: desk.deviceToken, params: { id: String(laptop.deviceId) } });
  expect(await onLaptop()).toBeNull();
  await onDesk();
  await call(me.DELETE, { method: "DELETE", token: desk.deviceToken });
  expect(await onDesk()).toBeNull();
  expect((await raw(live.GET, "/v1/live", { headers: { authorization: `Bearer ${desk.deviceToken}` } })).status).toBe(401);
});

test("a request that's too large says so", async () => {
  const token = await pc("large");
  const tooLarge = Object.assign(new Error("Content-length of 600000 exceeds limit of 524288 bytes."), { status: 413 });
  const request = { method: "PUT", url: "http://sync.test/v1/x", headers: new Headers({ authorization: `Bearer ${token}` }), json: () => Promise.reject(tooLarge), arrayBuffer: () => Promise.reject(tooLarge) };
  for (const handler of [items.PUT, piece.PUT]) {
    const res = (await handler({ request, url: new URL(request.url), params: { id: "a", n: "0" } } as unknown as RequestEvent)) as Response;
    expect([res.status, (await res.json()).error]).toEqual([413, "too_large"]);
  }
});

test("bad requests get a clear error, not a crash", async () => {
  const bad = await call(session.POST, { method: "POST", raw: "{not json" });
  expect(bad).toEqual({ status: 400, body: { error: "bad_request", message: "The request body must be JSON." } });
  expect((await call(session.POST, { method: "POST", body: { provider: "yahoo", idToken: "x", deviceName: "d" } })).body.message).toMatch(/provider/);
  expect((await call(items.GET, { path: "/v1/items?since=-1", token: "pmd_x" })).status).toBe(401);
  expect((await call(devices.GET)).body.error).toBe("unauthorized");
  expect((await call(device_.DELETE, { method: "DELETE", token: "pmd_x", params: { id: "abc" } })).status).toBe(401);
  const refused = await call(session.POST, { method: "POST", body: { provider: "microsoft", idToken: "not.a.jwt", deviceName: "d" } });
  expect(refused.status).toBe(401);
  // Registration is limited to fabrikam.io.
  const outsider = await issuer.microsoft({ oid: "o2", preferred_username: "eve@elsewhere.net" });
  const closed = await call(users.POST, { method: "POST", body: { provider: "microsoft", idToken: outsider, deviceName: "d", wrappedKey: "AA", kdfParams: {} } });
  expect(closed.body.error).toBe("registration_closed");
});

async function pc(who: string): Promise<string> {
  const signIn = { provider: "microsoft", idToken: await issuer.microsoft({ oid: who, preferred_username: `${who}@fabrikam.io` }), deviceName: "Desk" };
  return (await call(users.POST, { method: "POST", body: { ...signIn, wrappedKey: "AA", kdfParams: {} } })).body.deviceToken;
}

test("a chat bridge over the routes", async () => {
  const token = await pc("chat1");
  expect((await call(bridges.POST, { method: "POST", token })).body.error).toBe("bridges_off");
  expect((await call(health.GET)).body.features).toEqual(["live"]);
  process.env.BRIDGE_PORT = "3001";
  try {
    // The setting is read when the server starts. This keeps its database, which is in memory.
    expect((await call(health.GET)).body.features).toEqual(["live", "bridge"]);
    resetService();
    const token = await pc("chat1");
    const made = await call(bridges.POST, { method: "POST", token });
    like(made.body, "bridges.create.response");
    const params = { id: made.body.id as string };
    const bridge = (method: string, path: string, body?: unknown) =>
      bridgeCall(service(), new Request(`http://bridge/v1/bridge/${path}`, { method, headers: { authorization: `Bearer ${made.body.token}` }, body: body === undefined ? undefined : JSON.stringify(body) }));

    const first = { keys: "AA", version: 0 };
    like((await call(chatKeys.PUT, { method: "PUT", token, params, body: first })).body, "bridges.keys.ok.response");
    like((await call(chatKeys.PUT, { method: "PUT", token, params, body: first })).body, "bridges.keys.conflict.response");
    like((await call(bridges.GET, { token })).body, "bridges.response");
    like((await call(containers.POST, { method: "POST", token, params })).body, "bridges.container.response");
    like(await (await bridge("POST", "token")).json(), "bridge.token.response");
    expect((await call(say.POST, { method: "POST", token, params, body: examples["bridges.say.request"] })).body.error).toBe("bridge_away");

    const reader = async (res: Response) => {
      const r = res.body!.getReader();
      const next = async () => [...new TextDecoder().decode((await r.read()).value).matchAll(/^data: (.+)$/gm)].map((m) => JSON.parse(m[1]));
      await next();
      return next;
    };
    const atPc = await reader(await raw(live.GET, "/v1/live", { headers: { authorization: `Bearer ${token}` } }));
    const atBridge = await reader(await bridge("GET", "live"));
    const events = await atPc();
    expect((await call(say.POST, { method: "POST", token, params, body: examples["bridges.say.request"] })).status).toBe(204);
    like(await atBridge(), "bridge.live.events");
    const id = { id: "log1" };
    expect((await bridge("PUT", "logs/log1", examples["logs.append.request"])).status).toBe(200);
    events.push(...(await atPc()));
    expect((await bridge("POST", "say", { to: null, word: "x" })).status).toBe(204);
    events.push(...(await atPc()));
    const example = (type: string) => (examples["live.bridge.events"] as { type: string }[]).find((e) => e.type === type);
    expect(events.map((e) => e.type)).toEqual(["bridge", "log", "say"]);
    for (const e of events) expect(shape(e)).toEqual(shape(example(e.type)));

    like((await call(logs.GET, { token })).body, "logs.response");
    like((await call(log.GET, { token, params: id, path: "/v1/logs/log1?since=0&limit=1" })).body, "logs.read.response");
    expect((await call(removal.POST, { method: "POST", token, params: id, body: examples["logs.remove.request"] })).status).toBe(204);
    expect((await call(log.GET, { token, params: id })).body.entries[0]).toEqual({ seq: 1, removed: true, blob: "cHJvb2Y" });
    expect((await call(log.PUT, { method: "PUT", token, params: { id: "mine" }, body: { entries: [{ seq: 1, blob: "AA" }], bridge: params.id } })).body).toEqual({ head: 1 });

    const headers = { authorization: `Bearer ${token}` };
    const at = { id: "up", n: "0" };
    expect((await raw(piece.PUT, "/v1/files/up/0", { method: "PUT", headers, params: at, body: "data" })).status).toBe(204);
    expect(await (await bridge("GET", "files/up/0")).text()).toBe("data");
    expect(await (await raw(piece.GET, "/v1/files/up/0", { headers, params: at })).text()).toBe("data");
    expect((await call(file.DELETE, { method: "DELETE", token, params: { id: "up" } })).status).toBe(204);
    expect((await raw(piece.GET, "/v1/files/up/0", { headers, params: at })).status).toBe(404);
    expect((await call(bridge_.DELETE, { method: "DELETE", token, params })).status).toBe(204);
    expect((await call(logs.GET, { token })).body).toEqual([]);
  } finally {
    delete process.env.BRIDGE_PORT;
  }
});

test("a bridge's token is worth nothing on any public route", async () => {
  process.env.BRIDGE_PORT = "3001";
  resetService();
  const made = await call(bridges.POST, { method: "POST", token: await pc("chat2") });
  delete process.env.BRIDGE_PORT;
  const { token } = made.body;
  // It's a good one, where it belongs.
  const health = await bridgeCall(service(), new Request("http://bridge/v1/bridge/logs", { headers: { authorization: `Bearer ${token}` } }));
  expect([made.status, token, health.status]).toEqual([200, expect.stringMatching(/^pmd_/), 200]);
  const routes = import.meta.glob<Record<string, RequestHandler>>("./**/+server.ts", { eager: true });
  // These take no device token from anybody.
  const open = ["./health/+server.ts GET", "./session/+server.ts POST", "./users/+server.ts POST", "./hooks/[id]/+server.ts POST"];
  const tried: string[] = [];
  for (const [file, handlers] of Object.entries(routes)) {
    for (const [method, handler] of Object.entries(handlers)) {
      const name = `${file} ${method}`;
      if (open.includes(name)) continue;
      tried.push(name);
      const res = await call(handler, { method, token, params: { id: "1", n: "0" }, body: method === "GET" ? undefined : {} });
      expect([name, res.status, res.body?.error]).toEqual([name, 401, "unauthorized"]);
    }
  }
  expect(tried.length).toBeGreaterThan(20);
});
