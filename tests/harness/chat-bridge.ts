// The real chat bridge (bridge/), built and run for E2E tests between a sync server
// (sync-server.ts) and a stand-in for the program that talks to Signal (fake-signal.ts). The one
// for WhatsApp is the real one too, with a stand-in for WhatsApp behind it (fake-whatsapp.ts).

import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ROOT } from "./app.ts";
import type { SyncServer } from "./sync-server.ts";

const TARGET_DIR = join(ROOT, "bridge/target");
const built = (name: string) => join(TARGET_DIR, `debug/${name}${process.platform === "win32" ? ".exe" : ""}`);
const EXE = built("peetmail-bridge");
const WHATSAPP = built("peetmail-whatsapp");

/** Builds the bridge. Cargo knows best whether there's anything to do. */
export function ensureBridgeBuilt() {
  if (process.env.PEETMAIL_SKIP_BUILD === "1" && existsSync(EXE) && existsSync(WHATSAPP)) return;
  const r = spawnSync("cargo build --manifest-path bridge/Cargo.toml --workspace --bins --locked", { cwd: ROOT, stdio: "inherit", shell: true, env: { ...process.env, CARGO_TARGET_DIR: TARGET_DIR } });
  if (r.status !== 0) throw new Error("chat bridge build failed");
}

export async function startChatBridge({ server, signal, whatsapp, code }: { server: SyncServer; signal: { addr: string }; whatsapp: { url: string }; code: string }) {
  ensureBridgeBuilt();
  const dir = await mkdtemp(join(tmpdir(), "peetmail-bridge-test-"));
  let output = "";
  let proc: ChildProcess;
  const bridge = {
    log: () => output,
    /**
     * Everything in its folder, as bytes: for the plaintext canary. Not SQLite's lock table, which Windows keeps to itself.
     * And not the file of the program for WhatsApp: what encrypts that is only in the real build, and tested there
     * (`nothing_in_the_programs_file_can_be_read_without_the_key` in bridge/whatsapp/src/main.rs).
     */
    bytes: () => Buffer.concat(readdirSync(dir).filter((f) => !f.startsWith("whatsapp-")).map((f) => join(dir, f)).filter((f) => !f.endsWith("-shm") && statSync(f).isFile()).map((f) => readFileSync(f))),
    start(pairing = code) {
      proc = spawn(EXE, { env: { ...process.env, SERVER: server.bridgeUrl, PAIRING_CODE: pairing, DATA_DIR: dir, HELPER: `tcp:${signal.addr}`, WHATSAPP_HELPER: WHATSAPP, PEETMAIL_WHATSAPP_URL: whatsapp.url }, stdio: ["ignore", "pipe", "pipe"] });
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
