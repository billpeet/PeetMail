// Builds peetmail-cli (docs/AGENT-ACCESS.md) and puts it where the installers take it from:
// cli/out/peetmail-cli-<target>, the name Tauri looks for (src-tauri/tauri.programs.conf.json).
//
//   node scripts/cli.ts            a release build
//   node scripts/cli.ts --debug    a debug build

import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const debug = process.argv.includes("--debug");
const exe = process.platform === "win32" ? ".exe" : "";

const target = /^host: (.+)$/m.exec(execFileSync("rustc", ["-vV"], { encoding: "utf8" }))?.[1];
if (!target) throw new Error("rustc doesn't say what it builds for");
const args = ["build", "--manifest-path", "src-tauri/Cargo.toml", "-p", "peetmail-cli", "--features", "cli", "--locked"];
execFileSync("cargo", debug ? args : [...args, "--release"], { cwd: root, stdio: "inherit" });

const built = join(resolve(root, process.env.CARGO_TARGET_DIR ?? "src-tauri/target"), debug ? "debug" : "release", `peetmail-cli${exe}`);
const out = join(root, "cli/out");
mkdirSync(out, { recursive: true });
copyFileSync(built, join(out, `peetmail-cli-${target}${exe}`));
console.log(`cli/out/peetmail-cli-${target}${exe}`);
