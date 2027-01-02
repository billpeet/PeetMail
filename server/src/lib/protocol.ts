// The sync protocol's request and response bodies (docs/SYNC.md → Protocol), with checks for
// what clients send. JSON, camelCase. The Rust client has its own copy of these types; both
// sides test against the examples in protocol-fixtures/.
import { badRequest } from "#lib/server/errors.js";

export const PROTOCOL_VERSION = 1;

export type Provider = "microsoft" | "google";

/** `features`: what was added since the first version. "live": hooks and the live stream. "bridge": the chat bridge. */
export type Health = { ok: true; protocol: number; version: string; features: string[] };

export type SessionRequest = { provider: Provider; idToken: string; deviceName: string };
/** The key material is opaque to the server: a wrapped key and the KDF's parameters. */
export type RegisterRequest = SessionRequest & KeyRequest;
export type Session = { deviceId: number; deviceToken: string; wrappedKey: string; kdfParams: Record<string, unknown> };

export type LinkRequest = { provider: Provider; idToken: string };
export type LinkedAccount = { id: number; provider: Provider; email: string | null; linkedAt: string };

export type Item = { id: string; seq: number; blob: string; deleted: boolean };
export type Pull = { items: Item[]; cursor: number; more: boolean };
/** `baseSeq`: the version this change was made on; null for an item new to this device. */
export type PushItem = { id: string; blob: string; deleted: boolean; baseSeq: number | null };
export type PushRequest = { items: PushItem[] };
export type PushResult =
  | { id: string; status: "ok"; seq: number }
  | { id: string; status: "conflict"; seq: number; blob: string; deleted: boolean };
export type Push = { results: PushResult[] };

export type Device = { id: number; name: string; createdAt: string; lastSeenAt: string; current: boolean };
export type KeyRequest = { wrappedKey: string; kdfParams: Record<string, unknown> };

export type HookRequest = { name: string };
/** Microsoft is to call `/v1/hooks/<id>`, with `secret` as the subscription's clientState. */
export type Hook = { id: string; secret: string };

/** What the live stream says, one JSON object per server-sent event. */
export type LiveEvent =
  /** Something changed: `resource` is Microsoft's name for it, `hook` the hook's name. */
  | { type: "change"; hook: string; changeType: string; resource: string }
  /** The hook's subscription needs looking after, or was given up by another device. */
  | { type: "renew"; hook: string }
  /** Events may have been missed: look for yourself. */
  | { type: "gap" }
  /** What was missed has been said; from here on it's live. */
  | { type: "ready" }
  // The chat bridge. None of these are said again to a device that missed them: on connecting
  // it has to see for itself how far each log goes, and ask the bridge how it is.
  /** A log goes as far as `seq` now. */
  | { type: "log"; log: string; seq: number }
  /** Another PC has changed the chat keys. */
  | { type: "keys"; bridge: string; version: number }
  /** A container that's this bridge has come or gone. */
  | { type: "bridge"; bridge: string; device: number; connected: boolean }
  /** The bridge says something: which of its containers, and what. */
  | { type: "say"; bridge: string; device: number; word: string }
  /** Another PC has added a bridge, or removed one. */
  | { type: "bridges" };

/** What the bridge's own stream says. */
export type BridgeEvent = { type: "gap" } | { type: "ready" } | { type: "say"; from: number; name: string; word: string };

/** What gets a container in as a bridge: part of the code the user gives it. */
export type BridgeToken = { deviceId: number; token: string };
export type NewBridge = BridgeToken & { id: string };
/** `keys`: the chat keys, encrypted. More than one device while another is being paired. */
export type Bridge = { id: string; keys: string | null; version: number; createdAt: string; devices: { id: number; connected: boolean; createdAt: string; lastSeenAt: string }[] };
/** `version`: the one these were made from; 0 for the first. */
export type ChatKeysRequest = { keys: string; version: number };
export type ChatKeysResult = { status: "ok"; version: number } | { status: "conflict"; version: number; keys: string | null };

/** `device`: what began it. */
export type LogInfo = { id: string; bridge: string; device: number; writer: "bridge" | "pc"; hello: string | null; head: number };
export type LogHead = { id: string; head: number };
/** Of one that was removed, `blob` is the proof of that. */
export type LogEntry = { seq: number; removed: boolean; blob: string };
export type LogPage = { entries: LogEntry[]; head: number; more: boolean };
/**
 * `hello` comes with the first of a bridge's log, and `bridge` with the first of a PC's. `gap`:
 * the writer knows that the server has lost what's between its last and these.
 */
export type AppendRequest = { entries: { seq: number; blob: string }[]; hello: string | null; bridge: string | null; gap: boolean };
export type AppendResult = { head: number };
export type RemoveRequest = { entries: { seq: number; blob: string }[]; files: string[] };
/** `word` is for the other side to understand. */
export type SayRequest = { word: string };
export type BridgeSayRequest = { to: number | null; word: string };

/** `head`: with `behind`, how far the server has the log. */
export type ErrorBody = { error: string; message: string; head?: number };

export const LIMITS = {
  /** Items in one push. */
  pushItems: 500,
  /** Items in one pull page. */
  pullItems: 1000,
  /** Items a user may have (tombstones included). */
  userItems: 10_000,
  /** Characters in one blob (base64 of the ciphertext). */
  blob: 256 * 1024,
  itemId: 128,
  deviceName: 100,
  wrappedKey: 4096,
  kdfParams: 1024,
  idToken: 16 * 1024,
  /** Hooks a user may have: one per mail account. */
  userHooks: 50,
  /** Changes in one call from Microsoft, and the characters in the name of one. */
  notices: 1000,
  resource: 1024,
  /** Bridges a user may have, and containers that are one of them. */
  userBridges: 10,
  bridgeDevices: 5,
  /** Characters of the chat keys, encrypted. They only grow, by about 1000 for each new set. */
  chatKeys: 1024 * 1024,
  /** Characters in a record; `MAX_RECORD` in bridge/protocol/src/log.rs is the same. */
  record: 256 * 1024,
  /** Records in one request or page, and about how many characters a page may have. */
  records: 1000,
  logPage: 3 * 1024 * 1024,
  hello: 1024,
  proof: 256,
  word: 384 * 1024,
  /** Files that can be deleted in one request. */
  files: 1000,
  /** Bytes in a piece (`PIECE` in bridge/protocol/src/file.rs, encrypted), and pieces in a file. */
  piece: 3 * 1024 * 1024 + 64,
  pieces: 40,
  /** How long a file that doesn't belong to a log is kept. */
  fileMs: 60 * 60 * 1000,
};

// ---------- checks ----------

type Obj = Record<string, unknown>;

function object(v: unknown, what = "The request body"): Obj {
  if (typeof v !== "object" || v === null || Array.isArray(v)) throw badRequest(`${what} must be a JSON object.`);
  return v as Obj;
}

function string(o: Obj, key: string, max: number, pattern?: RegExp): string {
  const v = o[key];
  if (typeof v !== "string" || !v.length) throw badRequest(`"${key}" must be a non-empty string.`);
  if (v.length > max) throw badRequest(`"${key}" is too long (at most ${max} characters).`);
  if (pattern && !pattern.test(v)) throw badRequest(`"${key}" has characters it can't contain.`);
  return v;
}

function provider(o: Obj): Provider {
  const v = o.provider;
  if (v !== "microsoft" && v !== "google") throw badRequest(`"provider" must be "microsoft" or "google".`);
  return v;
}

function kdfParams(o: Obj): Record<string, unknown> {
  const v = object(o.kdfParams, `"kdfParams"`);
  if (JSON.stringify(v).length > LIMITS.kdfParams) throw badRequest(`"kdfParams" is too large.`);
  return v;
}

const ITEM_ID = /^[A-Za-z0-9_-]+$/;
const BASE64 = /^[A-Za-z0-9+/_=-]+$/;
const NO_CONTROL_CHARS = /^[^\p{Cc}]+$/u;

export function parseSessionRequest(body: unknown): SessionRequest {
  const o = object(body);
  return {
    provider: provider(o),
    idToken: string(o, "idToken", LIMITS.idToken),
    deviceName: string(o, "deviceName", LIMITS.deviceName, NO_CONTROL_CHARS).trim() || "Device",
  };
}

export function parseRegisterRequest(body: unknown): RegisterRequest {
  const o = object(body);
  return { ...parseSessionRequest(o), ...parseKeyRequest(o) };
}

export function parseLinkRequest(body: unknown): LinkRequest {
  const o = object(body);
  return { provider: provider(o), idToken: string(o, "idToken", LIMITS.idToken) };
}

export function parseKeyRequest(body: unknown): KeyRequest {
  const o = object(body);
  return { wrappedKey: string(o, "wrappedKey", LIMITS.wrappedKey, BASE64), kdfParams: kdfParams(o) };
}

export function parsePushRequest(body: unknown): PushRequest {
  const o = object(body);
  if (!Array.isArray(o.items)) throw badRequest(`"items" must be a list.`);
  if (o.items.length > LIMITS.pushItems) throw badRequest(`At most ${LIMITS.pushItems} items can go in one push.`);
  const seen = new Set<string>();
  const items = o.items.map((raw, i): PushItem => {
    const it = object(raw, `items[${i}]`);
    const id = string(it, "id", LIMITS.itemId, ITEM_ID);
    if (seen.has(id)) throw badRequest(`Item ${id} is in the push twice.`);
    seen.add(id);
    const baseSeq = it.baseSeq ?? null;
    if (baseSeq !== null && !(typeof baseSeq === "number" && Number.isSafeInteger(baseSeq) && baseSeq >= 0)) {
      throw badRequest(`"baseSeq" must be a whole number or null.`);
    }
    const deleted = it.deleted ?? false;
    if (typeof deleted !== "boolean") throw badRequest(`"deleted" must be true or false.`);
    return { id, blob: string(it, "blob", LIMITS.blob, BASE64), deleted, baseSeq };
  });
  return { items };
}

export function parseHookRequest(body: unknown): HookRequest {
  return { name: string(object(body), "name", LIMITS.itemId, ITEM_ID) };
}

/** One thing Microsoft says in a call to a hook. */
export type Notice = { clientState: unknown; lifecycle: boolean; changeType: string; resource: string };

export function parseNotices(body: unknown): Notice[] {
  const o = object(body);
  if (!Array.isArray(o.value)) throw badRequest(`"value" must be a list.`);
  if (o.value.length > LIMITS.notices) throw badRequest(`At most ${LIMITS.notices} changes can go in one call.`);
  return o.value.map((raw, i) => {
    const n = object(raw, `value[${i}]`);
    if (n.lifecycleEvent !== undefined) return { clientState: n.clientState, lifecycle: true, changeType: "", resource: "" };
    return { clientState: n.clientState, lifecycle: false, changeType: string(n, "changeType", 64), resource: string(n, "resource", LIMITS.resource) };
  });
}

/** A whole number from a query parameter, capped at `max`. */
export function parseCount(raw: string | null, fallback: number, max: number, name: string): number {
  if (raw === null || raw === "") return fallback;
  const n = Number(raw);
  if (!Number.isSafeInteger(n) || n < 0) throw badRequest(`"${name}" must be a whole number.`);
  return Math.min(n, max);
}

// ---------- the chat bridge ----------

function count(o: Obj, key: string): number {
  const v = o[key];
  if (typeof v !== "number" || !Number.isSafeInteger(v) || v < 0) throw badRequest(`"${key}" must be a whole number.`);
  return v;
}

const optional = (o: Obj, key: string, max: number, pattern?: RegExp) => ((o[key] ?? null) === null ? null : string(o, key, max, pattern));

/** An id made by a device: of a log or a file. */
export function parseId(id: string | undefined): string {
  return string({ id }, "id", LIMITS.itemId, ITEM_ID);
}

export function parsePiece(n: string | undefined): number {
  const v = Number(n);
  if (!/^\d+$/.test(n ?? "") || v >= LIMITS.pieces) throw badRequest(`A file has at most ${LIMITS.pieces} pieces.`);
  return v;
}

export function parseChatKeysRequest(body: unknown): ChatKeysRequest {
  const o = object(body);
  return { keys: string(o, "keys", LIMITS.chatKeys, BASE64), version: count(o, "version") };
}

function entries(o: Obj, max: number): { seq: number; blob: string }[] {
  if (!Array.isArray(o.entries)) throw badRequest(`"entries" must be a list.`);
  if (o.entries.length > LIMITS.records) throw badRequest(`At most ${LIMITS.records} records can go in one request.`);
  return o.entries.map((raw, i) => {
    const e = object(raw, `entries[${i}]`);
    return { seq: count(e, "seq"), blob: string(e, "blob", max, BASE64) };
  });
}

export function parseAppendRequest(body: unknown): AppendRequest {
  const o = object(body);
  const gap = o.gap ?? false;
  if (typeof gap !== "boolean") throw badRequest(`"gap" must be true or false.`);
  const all = entries(o, LIMITS.record);
  if (!all.length) throw badRequest("There are no records.");
  if (all[0].seq < 1 || all.some((e, i) => e.seq !== all[0].seq + i)) throw badRequest("Records must be numbered one after another, from 1.");
  return { entries: all, hello: optional(o, "hello", LIMITS.hello), bridge: optional(o, "bridge", LIMITS.itemId, ITEM_ID), gap };
}

export function parseRemoveRequest(body: unknown): RemoveRequest {
  const o = object(body);
  const files = o.files ?? [];
  if (!Array.isArray(files) || files.length > LIMITS.files) throw badRequest(`"files" must be a list of at most ${LIMITS.files}.`);
  return { entries: entries(o, LIMITS.proof), files: files.map((f) => parseId(f as string)) };
}

export function parseSayRequest(body: unknown): SayRequest {
  return { word: string(object(body), "word", LIMITS.word) };
}

export function parseBridgeSayRequest(body: unknown): BridgeSayRequest {
  const o = object(body);
  return { to: (o.to ?? null) === null ? null : count(o, "to"), ...parseSayRequest(o) };
}
