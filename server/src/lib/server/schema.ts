// The sync server's tables (docs/SYNC.md → Data model). Item blobs are ciphertext and item ids
// are HMACs: nothing here says what a user's settings are.
import { sql } from "drizzle-orm";
import { type AnySQLiteColumn, blob, index, integer, primaryKey, sqliteTable, text, uniqueIndex } from "drizzle-orm/sqlite-core";

const now = sql`(strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))`;

export const users = sqliteTable("users", {
  id: integer("id").primaryKey({ autoIncrement: true }),
  createdAt: text("created_at").notNull().default(now),
  /** The master key, wrapped with the passphrase-derived key. Opaque to the server. */
  wrappedKey: text("wrapped_key").notNull(),
  /** The KDF's parameters (JSON), so devices can derive the same key. Opaque to the server. */
  kdfParams: text("kdf_params").notNull(),
  /** The last item version handed out; each write takes the next. */
  seq: integer("seq").notNull().default(0),
});

/** Mail accounts that sign in to a user. */
export const identities = sqliteTable(
  "identities",
  {
    id: integer("id").primaryKey({ autoIncrement: true }),
    userId: integer("user_id")
      .notNull()
      .references(() => users.id, { onDelete: "cascade" }),
    /** "microsoft" or "google". */
    kind: text("kind").notNull(),
    /** Microsoft: `<tid>:<oid>`. Google: `sub`. */
    subject: text("subject").notNull(),
    /** The account's address, so the person running the server can tell users apart. */
    emailHint: text("email_hint"),
    linkedAt: text("linked_at").notNull().default(now),
  },
  (t) => [uniqueIndex("identities_kind_subject").on(t.kind, t.subject), index("identities_user").on(t.userId)],
);

export const devices = sqliteTable(
  "devices",
  {
    id: integer("id").primaryKey({ autoIncrement: true }),
    userId: integer("user_id")
      .notNull()
      .references(() => users.id, { onDelete: "cascade" }),
    name: text("name").notNull(),
    /** SHA-256 of the device token; the token itself is never stored. */
    tokenHash: text("token_hash").notNull(),
    /** The bridge it is, or null for a PC. */
    bridgeId: text("bridge_id").references((): AnySQLiteColumn => bridges.id, { onDelete: "cascade" }),
    /** A bridge's next token. From when it's used, the one before is worth nothing. */
    nextTokenHash: text("next_token_hash"),
    createdAt: text("created_at").notNull().default(now),
    lastSeenAt: text("last_seen_at").notNull().default(now),
    revokedAt: text("revoked_at"),
  },
  (t) => [uniqueIndex("devices_token_hash").on(t.tokenHash), uniqueIndex("devices_next_token_hash").on(t.nextTokenHash), index("devices_user").on(t.userId)],
);

/**
 * Public addresses Microsoft calls when something changes in a user's Teams chats. All of a
 * user's devices share one per mail account, because Microsoft allows one subscription.
 */
export const hooks = sqliteTable(
  "hooks",
  {
    /** Random, and the last part of the address. */
    id: text("id").primaryKey(),
    userId: integer("user_id")
      .notNull()
      .references(() => users.id, { onDelete: "cascade" }),
    /** What it's for: an HMAC made by the devices, like an item id. */
    name: text("name").notNull(),
    /** Every call has to carry it (`clientState`). */
    secret: text("secret").notNull(),
    createdAt: text("created_at").notNull().default(now),
  },
  (t) => [uniqueIndex("hooks_user_name").on(t.userId, t.name)],
);

export const items = sqliteTable(
  "items",
  {
    userId: integer("user_id")
      .notNull()
      .references(() => users.id, { onDelete: "cascade" }),
    itemId: text("item_id").notNull(),
    seq: integer("seq").notNull(),
    blob: text("blob").notNull(),
    deleted: integer("deleted", { mode: "boolean" }).notNull().default(false),
    updatedAt: text("updated_at").notNull().default(now),
  },
  (t) => [primaryKey({ columns: [t.userId, t.itemId] }), index("items_user_seq").on(t.userId, t.seq)],
);

// ---------- the chat bridge (docs/CHAT-BRIDGE.md) ----------

/** A chat bridge. The containers that are or were it are in `devices`. */
export const bridges = sqliteTable(
  "bridges",
  {
    /** Random. */
    id: text("id").primaryKey(),
    userId: integer("user_id")
      .notNull()
      .references(() => users.id, { onDelete: "cascade" }),
    /** The chat keys, encrypted by the PCs. */
    keys: text("keys"),
    /** Another each time they're stored. At random, so that one from before a restore doesn't fit. */
    version: integer("version").notNull().default(0),
    createdAt: text("created_at").notNull().default(now),
  },
  (t) => [index("bridges_user").on(t.userId)],
);

/** The messages of an account, as numbered records that only their writer adds to. */
export const logs = sqliteTable(
  "logs",
  {
    n: integer("n").primaryKey({ autoIncrement: true }),
    /** Made by the writer. */
    id: text("id").notNull(),
    userId: integer("user_id")
      .notNull()
      .references(() => users.id, { onDelete: "cascade" }),
    bridgeId: text("bridge_id")
      .notNull()
      .references(() => bridges.id, { onDelete: "cascade" }),
    /** "bridge" or "pc". */
    writer: text("writer").notNull(),
    /** Which device began it. */
    deviceId: integer("device_id").notNull(),
    /** The bridge's public keys, as it says them. */
    hello: text("hello"),
    /** The last number there is. */
    head: integer("head").notNull().default(0),
    createdAt: text("created_at").notNull().default(now),
  },
  (t) => [uniqueIndex("logs_user_id").on(t.userId, t.id), index("logs_bridge").on(t.bridgeId)],
);

export const records = sqliteTable(
  "records",
  {
    log: integer("log")
      .notNull()
      .references(() => logs.n, { onDelete: "cascade" }),
    seq: integer("seq").notNull(),
    /** Then `blob` is the proof that a PC did it. */
    removed: integer("removed", { mode: "boolean" }).notNull().default(false),
    blob: text("blob").notNull(),
    createdAt: text("created_at").notNull().default(now),
  },
  (t) => [primaryKey({ columns: [t.log, t.seq] })],
);

/** Pictures that belong to a log, and files on their way between a PC and the bridge. */
export const files = sqliteTable(
  "files",
  {
    n: integer("n").primaryKey({ autoIncrement: true }),
    /** Made by who stores it. */
    id: text("id").notNull(),
    userId: integer("user_id")
      .notNull()
      .references(() => users.id, { onDelete: "cascade" }),
    log: integer("log").references(() => logs.n, { onDelete: "cascade" }),
    /** Milliseconds since 1970. Null for one that belongs to a log. */
    expiresAt: integer("expires_at"),
    /** Removed with its record. It stays away, also if it's sent again. */
    gone: integer("gone", { mode: "boolean" }).notNull().default(false),
    createdAt: text("created_at").notNull().default(now),
  },
  (t) => [uniqueIndex("files_user_id").on(t.userId, t.id), index("files_log").on(t.log), index("files_expires").on(t.expiresAt)],
);

export const pieces = sqliteTable(
  "pieces",
  {
    file: integer("file")
      .notNull()
      .references(() => files.n, { onDelete: "cascade" }),
    n: integer("n").notNull(),
    data: blob("data", { mode: "buffer" }).notNull(),
  },
  (t) => [primaryKey({ columns: [t.file, t.n] })],
);
