// What the server does for a chat bridge and the PCs that use it (docs/CHAT-BRIDGE.md): it
// keeps the log of encrypted messages and the chat keys, and passes on what the two sides say
// to each other. It can read none of it. Both sides check what they get from here, so what this
// has to get right is not to lose anything, and not to let a bridge do more than it should.
import { randomBytes, randomInt } from "node:crypto";
import { and, asc, count, eq, gt, inArray, isNull, lte, or, sql } from "drizzle-orm";
import {
  LIMITS,
  type AppendRequest,
  type AppendResult,
  type Bridge,
  type BridgeEvent,
  type BridgeSayRequest,
  type BridgeToken,
  type ChatKeysRequest,
  type ChatKeysResult,
  type LiveEvent,
  type LogHead,
  type LogInfo,
  type LogPage,
  type NewBridge,
  type RemoveRequest,
} from "#lib/protocol.js";
import type { Db } from "./db.js";
import { badRequest, SyncError } from "./errors.js";
import { createLive } from "./live.js";
import { bridges, devices, files, logs, pieces, records } from "./schema.js";
import { SEEN_EVERY_MS, type Auth } from "./service.js";

/** A container that's signed in as a bridge. */
export type BridgeAuth = Auth & { bridge: string };

type Tx = Parameters<Parameters<Db["transaction"]>[0]>[0];

const WIPE_AGAIN_MS = 2000;

const off = () => new SyncError(404, "bridges_off", "This sync server has no chat bridges: BRIDGE_PORT isn't set.");
const notFound = (what: string) => new SyncError(404, "not_found", `No such ${what}.`);

export function createBridging(
  db: Db,
  pcs: ReturnType<typeof createLive<LiveEvent>>,
  { newToken, bearer, now, on }: { newToken: () => { token: string; tokenHash: string }; bearer: (header: string | null) => string; now: () => number; on: boolean },
) {
  let again: NodeJS.Timeout | undefined;
  const nowIso = () => new Date(now()).toISOString();

  const streams = createLive<BridgeEvent>(({ userId, deviceId }, connected) => {
    const device = db.select().from(devices).where(eq(devices.id, deviceId)).get();
    if (device?.bridgeId) pcs.pass(userId, { type: "bridge", bridge: device.bridgeId, device: deviceId, connected });
    // A container has one connection. If it opens another, the one before is dead, and would hide
    // that it's gone.
  }, 1);

  /** The user's bridge with this id. */
  function bridge(userId: number, id: string) {
    const b = db.select().from(bridges).where(and(eq(bridges.id, id), eq(bridges.userId, userId))).get();
    if (!b) throw notFound("bridge");
    return b;
  }

  const containers = (bridgeId: string) =>
    db.select().from(devices).where(and(eq(devices.bridgeId, bridgeId), isNull(devices.revokedAt))).orderBy(asc(devices.id)).all();

  function container(tx: Db | Tx, userId: number, bridgeId: string): BridgeToken {
    const { token, tokenHash } = newToken();
    const at = nowIso();
    const row = tx.insert(devices).values({ userId, bridgeId, name: "Chat bridge", tokenHash, createdAt: at, lastSeenAt: at }).returning({ id: devices.id }).get();
    return { deviceId: row.id, token };
  }

  function log(tx: Db | Tx, auth: Auth, id: string) {
    return tx.select().from(logs).where(and(eq(logs.userId, auth.userId), eq(logs.id, id))).get();
  }

  /**
   * What a log is written by: the container that began it, or any of the PCs. Not another
   * container that is or was the same bridge: what it puts there can't be read, and would be in
   * the way of what belongs there.
   */
  function mayWrite(auth: Auth | BridgeAuth, l: typeof logs.$inferSelect): void {
    const mine = "bridge" in auth ? l.writer === "bridge" && l.deviceId === auth.deviceId : l.writer === "pc";
    if (!mine) throw new SyncError(403, "not_yours", "Only who began a log can add to it.");
  }

  /** Deletes files that have had their time. */
  function sweep(): void {
    if (db.delete(files).where(lte(files.expiresAt, now())).run().changes) wipe();
  }

  /** The user's PCs see for themselves which bridges there are. */
  const changed = (auth: Auth) => pcs.pass(auth.userId, { type: "bridges" }, (d) => d !== auth.deviceId);

  return {
    sweep,
    wipe,
    close: streams.close,
    forget: streams.forget,

    // ---------- for PCs ----------

    create(auth: Auth): NewBridge {
      if (!on) throw off();
      const made = db.transaction((tx) => {
        const have = tx.select({ n: count() }).from(bridges).where(eq(bridges.userId, auth.userId)).get()!.n;
        if (have >= LIMITS.userBridges) throw new SyncError(413, "too_many_bridges", `A sync account can have at most ${LIMITS.userBridges} chat bridges.`);
        const id = randomBytes(16).toString("base64url");
        tx.insert(bridges).values({ id, userId: auth.userId, createdAt: nowIso() }).run();
        return { id, ...container(tx, auth.userId, id) };
      });
      changed(auth);
      return made;
    },

    list(auth: Auth): Bridge[] {
      const all = db.select().from(bridges).where(eq(bridges.userId, auth.userId)).orderBy(asc(bridges.createdAt)).all();
      return all.map(({ id, keys, version, createdAt }) => ({
        id,
        keys,
        version,
        createdAt,
        devices: containers(id).map((d) => ({ id: d.id, connected: streams.listening(d.id), createdAt: d.createdAt, lastSeenAt: d.lastSeenAt })),
      }));
    },

    /**
     * Another container for this bridge, for when it's paired again. Those before go on until a
     * PC revokes them like any device, so nothing stops if it comes to nothing.
     */
    addContainer(auth: Auth, id: string): BridgeToken {
      if (!on) throw off();
      bridge(auth.userId, id);
      if (containers(id).length >= LIMITS.bridgeDevices) throw new SyncError(413, "too_many_devices", "This bridge has been paired too often. Sign the old ones out first.");
      return container(db, auth.userId, id);
    },

    /** Deletes a bridge, with its logs and the keys to them. */
    remove(auth: Auth, id: string): void {
      bridge(auth.userId, id);
      const gone = new Set(containers(id).map((d) => d.id));
      db.delete(bridges).where(eq(bridges.id, id)).run();
      wipe();
      streams.close((s) => gone.has(s.deviceId));
      changed(auth);
    },

    /** Stores the chat keys, if they were made from the ones that are here. */
    setKeys(auth: Auth, id: string, req: ChatKeysRequest): ChatKeysResult {
      const { keys, version } = bridge(auth.userId, id);
      if (version !== req.version) return { status: "conflict", version, keys };
      const next = randomInt(1, 2 ** 47);
      db.update(bridges).set({ keys: req.keys, version: next }).where(eq(bridges.id, id)).run();
      pcs.pass(auth.userId, { type: "keys", bridge: id, version: next }, (d) => d !== auth.deviceId);
      return { status: "ok", version: next };
    },

    logs(auth: Auth): LogInfo[] {
      const all = db.select().from(logs).where(eq(logs.userId, auth.userId)).orderBy(asc(logs.n)).all();
      return all.map((l) => ({ id: l.id, bridge: l.bridgeId, device: l.deviceId, writer: l.writer as LogInfo["writer"], hello: l.hello, head: l.head }));
    },

    /** Records after `since`. A page ends early when it gets too big. */
    read(auth: Auth, id: string, since: number, limit: number): LogPage {
      const l = log(db, auth, id);
      if (!l) throw notFound("log");
      const sizes = db
        .select({ seq: records.seq, size: sql<number>`length(${records.blob})` })
        .from(records)
        .where(and(eq(records.log, l.n), gt(records.seq, since)))
        .orderBy(asc(records.seq))
        .limit(limit)
        .all();
      let size = 0;
      const last = sizes.filter((r, i) => (size += r.size) <= LIMITS.logPage || i === 0).at(-1)?.seq ?? since;
      const entries = db
        .select({ seq: records.seq, removed: records.removed, blob: records.blob })
        .from(records)
        .where(and(eq(records.log, l.n), gt(records.seq, since), lte(records.seq, last)))
        .orderBy(asc(records.seq))
        .all();
      return { entries, head: l.head, more: last < l.head };
    },

    /** Puts proofs in the place of records, and deletes the log's files that go with them. */
    removeRecords(auth: Auth, id: string, req: RemoveRequest): void {
      db.transaction((tx) => {
        const l = log(tx, auth, id);
        if (!l) throw notFound("log");
        for (const { seq, blob } of req.entries) {
          tx.update(records)
            .set({ removed: true, blob })
            .where(and(eq(records.log, l.n), eq(records.seq, seq), eq(records.removed, false)))
            .run();
        }
        if (!req.files.length) return;
        // Its name stays: the bridge may be about to send it again, not having heard that it arrived.
        const gone = tx.update(files).set({ gone: true }).where(and(eq(files.log, l.n), inArray(files.id, req.files))).returning({ n: files.n }).all();
        if (gone.length) tx.delete(pieces).where(inArray(pieces.file, gone.map((f) => f.n))).run();
      });
      wipe();
    },

    /** For every container that's this bridge. Which of them it's meant for is in the word. */
    sayToBridge(auth: Auth, id: string, word: string): void {
      bridge(auth.userId, id);
      const name = db.select({ name: devices.name }).from(devices).where(eq(devices.id, auth.deviceId)).get()!.name;
      const all = new Set(containers(id).map((d) => d.id));
      if (!streams.pass(auth.userId, { type: "say", from: auth.deviceId, name, word }, (d) => all.has(d))) {
        throw new SyncError(503, "bridge_away", "The chat bridge isn't connected.");
      }
    },

    // ---------- for the bridge ----------

    /** The container behind a bearer token. Using a new one ends the one before. */
    authenticate(header: string | null): BridgeAuth {
      const hash = bearer(header);
      const device = db.select().from(devices).where(or(eq(devices.tokenHash, hash), eq(devices.nextTokenHash, hash))).get();
      if (!device?.bridgeId) throw new SyncError(401, "unauthorized", "This isn't a chat bridge's token.");
      if (device.revokedAt) throw new SyncError(401, "device_revoked", "This chat bridge was signed out.");
      const renewed = device.nextTokenHash === hash;
      if (renewed || now() - Date.parse(device.lastSeenAt) > SEEN_EVERY_MS) {
        db.update(devices).set({ lastSeenAt: nowIso(), ...(renewed && { tokenHash: hash, nextTokenHash: null }) }).where(eq(devices.id, device.id)).run();
      }
      // What was opened with the one before ends with it.
      if (renewed) streams.close((s) => s.deviceId === device.id);
      return { userId: device.userId, deviceId: device.id, bridge: device.bridgeId };
    },

    /** Another token. Until it's used the one before goes on working, as the bridge may not have saved it. */
    renewToken(auth: BridgeAuth): { token: string } {
      const { token, tokenHash } = newToken();
      db.update(devices).set({ nextTokenHash: tokenHash }).where(eq(devices.id, auth.deviceId)).run();
      return { token };
    },

    listen(auth: BridgeAuth): ReadableStream<Uint8Array> {
      return streams.listen(auth, null);
    },

    /** Something for one PC, or for all that are connected. */
    sayToPcs(auth: BridgeAuth, { to, word }: BridgeSayRequest): void {
      pcs.pass(auth.userId, { type: "say", bridge: auth.bridge, device: auth.deviceId, word }, (d) => to === null || d === to);
    },

    /** How far this container's logs go. */
    heads(auth: BridgeAuth): LogHead[] {
      return db.select({ id: logs.id, head: logs.head }).from(logs).where(and(eq(logs.userId, auth.userId), eq(logs.writer, "bridge"), eq(logs.deviceId, auth.deviceId))).orderBy(asc(logs.n)).all();
    },

    // ---------- for both ----------

    /**
     * Adds records to a log, and starts it with the first. Ones that are here already are left
     * alone, if they're the same or have been removed since: the writer didn't hear that they
     * had arrived.
     */
    append(auth: Auth | BridgeAuth, id: string, req: AppendRequest): AppendResult {
      const head = db.transaction((tx) => {
        let l = log(tx, auth, id);
        if (l) mayWrite(auth, l);
        const first = req.entries[0].seq;
        const head = l?.head ?? 0;
        if (first > head + 1 && !req.gap) {
          throw new SyncError(409, "behind", `The server has this log up to ${head}.`, { head });
        }
        if (!l) {
          const isBridge = "bridge" in auth;
          if (isBridge && !req.hello) throw badRequest(`A bridge's log begins with its "hello".`);
          if (!isBridge && !req.bridge) throw badRequest(`"bridge" says which bridge's keys the log is for.`);
          const bridgeId = isBridge ? auth.bridge : bridge(auth.userId, req.bridge!).id;
          l = tx.insert(logs).values({ id, userId: auth.userId, bridgeId, writer: isBridge ? "bridge" : "pc", deviceId: auth.deviceId, hello: isBridge ? req.hello : null, createdAt: nowIso() }).returning().get();
        }
        const last = req.entries.at(-1)!.seq;
        const have = new Map(
          tx.select().from(records).where(and(eq(records.log, l.n), gt(records.seq, first - 1), lte(records.seq, last))).all().map((r) => [r.seq, r]),
        );
        const at = nowIso();
        for (const { seq, blob } of req.entries) {
          const r = have.get(seq);
          if (seq > head) tx.insert(records).values({ log: l.n, seq, blob, createdAt: at }).run();
          else if (!r || (!r.removed && r.blob !== blob)) throw new SyncError(409, "different", `The server has another record ${seq}.`, { head });
        }
        if (last > head) tx.update(logs).set({ head: last }).where(eq(logs.n, l.n)).run();
        return Math.max(head, last);
      });
      pcs.pass(auth.userId, { type: "log", log: id, seq: head }, (d) => d !== auth.deviceId);
      return { head };
    },

    /** Stores a piece of a file: for good if it belongs to a log of the caller's, else for an hour. */
    putPiece(auth: Auth | BridgeAuth, id: string, n: number, data: Buffer, logId: string | null): void {
      sweep();
      db.transaction((tx) => {
        let belongs: number | null = null;
        if (logId !== null) {
          const l = log(tx, auth, logId);
          if (!l) throw notFound("log");
          mayWrite(auth, l);
          belongs = l.n;
        }
        const have = tx.select().from(files).where(and(eq(files.userId, auth.userId), eq(files.id, id))).get();
        if (have?.gone) return;
        if (have && have.log !== belongs) throw new SyncError(409, "different", "There's another file with this id.");
        const file = have ?? tx.insert(files).values({ id, userId: auth.userId, log: belongs, expiresAt: belongs === null ? now() + LIMITS.fileMs : null, createdAt: nowIso() }).returning().get();
        tx.insert(pieces).values({ file: file.n, n, data }).onConflictDoUpdate({ target: [pieces.file, pieces.n], set: { data } }).run();
      });
    },

    piece(auth: Auth | BridgeAuth, id: string, n: number): Buffer {
      const found = db
        .select({ data: pieces.data })
        .from(pieces)
        .innerJoin(files, eq(files.n, pieces.file))
        .where(and(eq(files.userId, auth.userId), eq(files.id, id), eq(pieces.n, n), or(isNull(files.expiresAt), gt(files.expiresAt, now()))))
        .get();
      if (!found) throw notFound("file");
      return found.data;
    },

    /** A file that was on its way has arrived. Ones that belong to a log go with their record. */
    deleteFile(auth: Auth | BridgeAuth, id: string): void {
      if (db.delete(files).where(and(eq(files.userId, auth.userId), eq(files.id, id), isNull(files.log))).run().changes) wipe();
    },
  };

  /**
   * What was deleted is overwritten in the database (`secure_delete`). It's still in the WAL,
   * until that's emptied. While something else reads the database, a backup say, that can't be
   * done: then it's tried again, without holding up everybody else.
   */
  function wipe(): void {
    clearTimeout(again);
    db.$client.pragma("busy_timeout = 20");
    let busy = true;
    try {
      [{ busy }] = (db.$client.pragma("wal_checkpoint(TRUNCATE)") as { busy: number }[]).map((r) => ({ busy: r.busy !== 0 }));
    } finally {
      db.$client.pragma("busy_timeout = 5000");
    }
    if (busy) again = setTimeout(wipe, WIPE_AGAIN_MS).unref();
  }
}
