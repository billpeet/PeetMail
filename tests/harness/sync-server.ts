// The real settings sync server (server/), built and run for E2E tests, trusting the fake
// Graph's id_tokens (its discovery document and keys). Each test gets its own server and
// database.

import { DatabaseSync } from "node:sqlite";
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { connect, createServer, type AddressInfo, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { freePort, ROOT } from "./app.ts";
import { CLIENT_ID } from "./fake-graph.ts";

const SERVER = join(ROOT, "server");
const BUILD = join(SERVER, "build");
const STAMP = join(SERVER, "build", ".harness-stamp");

function newestMtime(path: string): number {
  if (!existsSync(path)) return 0;
  const st = statSync(path);
  if (!st.isDirectory()) return st.mtimeMs;
  return Math.max(0, ...readdirSync(path).map((n) => newestMtime(join(path, n))));
}

/** Builds the server (pnpm --filter peetmail-sync build) if its sources changed since. */
export function ensureSyncServerBuilt({ log = console.log }: { log?: (msg: string) => void } = {}) {
  if (process.env.PEETMAIL_SKIP_BUILD === "1" && existsSync(STAMP)) return;
  const sources = ["src", "drizzle", "package.json", "vite.config.js"].map((p) => newestMtime(join(SERVER, p)));
  if (existsSync(STAMP) && statSync(STAMP).mtimeMs >= Math.max(...sources)) return;
  log("building the sync server (pnpm --filter peetmail-sync build)…");
  const r = spawnSync("pnpm --filter peetmail-sync build", { cwd: ROOT, stdio: "inherit", shell: true });
  if (r.status !== 0) throw new Error("sync server build failed");
  writeFileSync(STAMP, new Date().toISOString());
}

export type SyncServer = {
  url: string;
  /** Where a chat bridge connects. */
  bridgeUrl: string;
  databasePath: string;
  /** The server's SQLite file (with its WAL), as bytes: for the plaintext canary. */
  databaseBytes: () => Buffer;
  log: () => string;
  /** Stops it and starts it again on the same database, running `down` in between. */
  restart: (down?: () => Promise<void> | void) => Promise<void>;
  /** Copies its database, which has to have been closed by then. Returns what puts that back. */
  backup: () => Promise<() => Promise<void>>;
  close: () => Promise<void>;
};

/**
 * A way to the server that can lose the live connections and keep them out (`cut`), while
 * everything else, Microsoft's calls included, gets through.
 */
export async function flakyRoute(server: SyncServer) {
  const live = new Set<Socket>();
  let down = false;
  const proxy = createServer((near) => {
    const far = connect(Number(new URL(server.url).port), "127.0.0.1");
    const end = () => (near.destroy(), far.destroy(), live.delete(near));
    near.on("data", (chunk) => {
      if (chunk.includes("GET /v1/live")) {
        if (down) return end();
        live.add(near);
      }
      far.write(chunk);
    });
    far.pipe(near);
    for (const s of [near, far]) s.on("error", end).on("close", end);
  });
  await new Promise<void>((r) => proxy.listen(0, "127.0.0.1", r));
  return {
    url: `http://127.0.0.1:${(proxy.address() as AddressInfo).port}`,
    cut() {
      down = true;
      for (const s of live) s.destroy();
    },
    restore: () => void (down = false),
    close: () => new Promise<void>((r) => (proxy.close(() => r()), live.forEach((s) => s.destroy()))),
  };
}

/** Starts a server that trusts tokens from the fake Graph at `authorityUrl` (…/oauth). */
export async function startSyncServer({ authorityUrl, allowRegister = "*" }: { authorityUrl: string; allowRegister?: string }): Promise<SyncServer> {
  ensureSyncServerBuilt();
  const dir = await mkdtemp(join(tmpdir(), "peetmail-sync-test-"));
  const port = await freePort();
  const bridgePort = await freePort();
  const dbPath = join(dir, "sync.db");
  let output = "";
  const run = () => spawn(process.execPath, [BUILD], {
    cwd: SERVER,
    env: {
      ...process.env,
      PORT: String(port),
      HOST: "127.0.0.1",
      BRIDGE_PORT: String(bridgePort),
      BODY_SIZE_LIMIT: "4M",
      DATABASE_PATH: dbPath,
      MIGRATIONS_DIR: join(SERVER, "drizzle"),
      ALLOW_REGISTER: allowRegister,
      MICROSOFT_CLIENT_IDS: CLIENT_ID,
      MICROSOFT_DISCOVERY_URL: `${authorityUrl}/v2.0/.well-known/openid-configuration`,
      GOOGLE_CLIENT_IDS: "",
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const url = `http://127.0.0.1:${port}`;
  let proc: ChildProcess;
  async function start() {
    proc = run();
    proc.stdout?.on("data", (d) => (output += d));
    proc.stderr?.on("data", (d) => (output += d));
    const deadline = Date.now() + 20_000;
    for (;;) {
      if (proc.exitCode !== null) throw new Error(`sync server exited: ${output}`);
      try {
        if ((await fetch(`${url}/v1/health`)).ok) break;
      } catch {}
      if (Date.now() > deadline) throw new Error(`sync server didn't start: ${output}`);
      await new Promise((r) => setTimeout(r, 100));
    }
  }
  async function stop() {
    proc.kill();
    await new Promise((r) => (proc.exitCode !== null || proc.signalCode !== null ? r(null) : proc.once("exit", r)));
  }
  await start();
  return {
    url,
    bridgeUrl: `http://127.0.0.1:${bridgePort}`,
    databasePath: dbPath,
    databaseBytes: () => Buffer.concat([dbPath, `${dbPath}-wal`].filter(existsSync).map((f) => readFileSync(f))),
    log: () => output,
    restart: async (down) => {
      await stop();
      await down?.();
      await start();
    },
    backup: async () => {
      await stop();
      // It was killed: what's only in the WAL yet has to go in as well.
      const db = new DatabaseSync(dbPath);
      db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
      db.close();
      const copy = readFileSync(dbPath);
      await start();
      return async () => {
        await stop();
        for (const end of ["-wal", "-shm"]) await rm(dbPath + end, { force: true });
        writeFileSync(dbPath, copy);
        await start();
      };
    },
    close: async () => {
      await stop();
      await rm(dir, { recursive: true, force: true }).catch(() => {});
    },
  };
}
