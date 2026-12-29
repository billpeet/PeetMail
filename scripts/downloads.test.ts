import { expect, it } from "vitest";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { buildDownloads, download } from "./downloads.ts";
import { firstInstall, signingConfig } from "./windows-package.ts";

const repo = "billpeet/PeetMail";
function release(version: string) {
  const tag = version.includes("canary") ? "canary-v" : "v";
  const url = `https://github.com/billpeet/peetmail/releases/download/${tag}${version}/PeetMail_${version}`;
  return { version, platforms: {
    "windows-x86_64": { url: url + "_x64-setup.exe" },
    "linux-x86_64-appimage": { url: url + "_amd64.AppImage" },
  } };
}

it("builds stable paths, keeps Canary separate and handles a missing Linux build", () => {
  const out = mkdtempSync(join(tmpdir(), "peetmail-pages-"));
  const read = (path = "") => readFileSync(join(out, path, "index.html"), "utf8");
  try {
    const feeds = { stable: release("1.2.0"), canary: release("1.2.1-canary.30") };
    buildDownloads(out, repo, feeds);
    expect(read("download/windows")).toContain("/v1.2.0/PeetMail_1.2.0_x64-setup.exe");
    expect(read("download/linux")).toContain("/v1.2.0/PeetMail_1.2.0_amd64.AppImage");
    expect(read("download/canary/windows")).toContain("/canary-v1.2.1-canary.30/PeetMail_1.2.1-canary.30_x64-setup.exe");
    expect(read("download/canary/linux")).toContain("/canary-v1.2.1-canary.30/PeetMail_1.2.1-canary.30_amd64.AppImage");
    expect(read()).not.toMatch(/@(canary|stable|repo)/);
    buildDownloads(out, repo, { ...feeds, stable: { version: "0.2.0", platforms: { "windows-x86_64": release("0.2.0").platforms["windows-x86_64"] } } });
    expect(read()).not.toContain('href="./download/linux/"');
    expect(read("download/linux")).not.toContain("refresh");
  } finally {
    rmSync(out, { recursive: true, force: true });
  }
});

it("refuses mismatched releases and redirects outside the repository", () => {
  expect(() => download(repo, "stable", "windows", release("1.0.0-canary.2"))).toThrow();
  expect(() => download(repo, "canary", "windows", release("1.0.0"))).toThrow();
  const feed = release("1.0.0");
  feed.platforms["windows-x86_64"].url = "https://example.org/PeetMail_1.0.0_x64-setup.exe";
  expect(() => download(repo, "stable", "windows", feed)).toThrow();
});

it("only uses passive first install for a new interactive install and preserves updater handling", () => {
  const source = "Function .onInit\n  ; Abort downgrades if they are disabled\nFunctionEnd\nFunction .onInstSuccess\n  ; updater /R";
  const installer = firstInstall(source);
  expect(installer).toContain('${If} $R0 == ""');
  expect(installer).toContain('"${UNINSTKEY}" "UninstallString"');
  expect(installer).toContain("StrCpy $PassiveMode 1");
  expect(installer).toContain("nsis_tauri_utils::RunAsUser");
  expect(installer).toContain("; updater /R");
  expect(() => firstInstall("unrecognised template")).toThrow();
});

it("requires a complete Artifact Signing configuration when enabled", () => {
  expect(signingConfig({})).toBeNull();
  const env = { PEETMAIL_SIGNING_ACCOUNT: "account", PEETMAIL_SIGNING_PROFILE: "profile" };
  expect(() => signingConfig(env)).toThrow();
  expect(() => signingConfig({ ...env, PEETMAIL_SIGNING_ENDPOINT: "https://example.org" })).toThrow();
  expect(signingConfig({ ...env, PEETMAIL_SIGNING_ENDPOINT: "https://eus.codesigning.azure.net" }))
    .toMatchObject({ CodeSigningAccountName: "account", CertificateProfileName: "profile" });
});
