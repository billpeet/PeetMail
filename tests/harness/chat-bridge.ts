// The real chat bridge (bridge/), built and run for E2E tests between a sync server
// (sync-server.ts) and a stand-in for the program that talks to Signal (fake-signal.ts).

import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ROOT } from "./app.ts";
import type { SyncServer } from "./sync-server.ts";

const TARGET_DIR = join(ROOT, "bridge/target");
const EXE = join(TARGET_DIR, `debug/peetmail-bridge${process.platform === "win32" ? ".exe" : ""}`);

/** Builds the bridge. Cargo knows best whether there's anything to do. */
export function ensureBridgeBuilt() {
  if (process.env.PEETMAIL_SKIP_BUILD === "1" && existsSync(EXE)) return;
  const r = spawnSync("cargo build --manifest-path bridge/Cargo.toml --locked", { cwd: ROOT, stdio: "inherit", shell: true, env: { ...process.env, CARGO_TARGET_DIR: TARGET_DIR } });
  if (r.status !== 0) throw new Error("chat bridge build failed");
}

export async function startChatBridge({ server, signal, code }: { server: SyncServer; signal: { addr: string }; code: string }) {
  ensureBridgeBuilt();
  const dir = await mkdtemp(join(tmpdir(), "peetmail-bridge-test-"));
  let output = "";
  let proc: ChildProcess;
  const bridge = {
    log: () => output,
    /** Everything in its folder, as bytes: for the plaintext canary. Not SQLite's lock table, which Windows keeps to itself. */
    bytes: () => Buffer.concat(readdirSync(dir).map((f) => join(dir, f)).filter((f) => !f.endsWith("-shm") && statSync(f).isFile()).map((f) => readFileSync(f))),
    start(pairing = code) {
      proc = spawn(EXE, { env: { ...process.env, SERVER: server.bridgeUrl, PAIRING_CODE: pairing, DATA_DIR: dir, HELPER: `tcp:${signal.addr}` }, stdio: ["ignore", "pipe", "pipe"] });
      proc.stderr?.on("data", (d) => (output += d));
    },
    async stop() {
      if (proc.exitCode !== null || proc.signalCode !== null) return;
      proc.kill();
      await new Promise((r) => proc.once("exit", r));
    },
    async close() {
      await bridge.stop();
      await rm(dir, { recursive: true, force: true, maxRetries: 5 }).catch(() => {});
    },
  };
  bridge.start();
  return bridge;
}
