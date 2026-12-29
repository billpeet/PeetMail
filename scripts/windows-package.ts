// Release-only config overlay. Use the pinned CLI's own NSIS template, keeping
// the normal wizard for maintenance and the updater's /S /UPDATE /R behaviour.
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const templateHash = "e313b8af98f5359f0008aeff78138e3b29e905537d79a30f4c709eaccecf4c10";

export function firstInstall(source: string) {
  const init = "  ; Abort downgrades if they are disabled";
  const success = "Function .onInstSuccess";
  if (!source.includes(init) || !source.includes(success)) throw new Error("Review the new Tauri installer template");
  return source.replace("Function .onInit", "Var PeetFirstInstall\nFunction .onInit")
    .replace(init, [
      '  ${GetParameters} $R0',
      '  ${If} $R0 == ""',
      '    ReadRegStr $R1 SHCTX "${UNINSTKEY}" "UninstallString"',
      '    ${If} $R1 == ""',
      '    ${AndIfNot} ${FileExists} "$INSTDIR\\${MAINBINARYNAME}.exe"',
      '      StrCpy $PeetFirstInstall 1',
      '      StrCpy $PassiveMode 1',
      '    ${EndIf}',
      '  ${EndIf}', init,
    ].join("\n"))
    .replace(success, [success,
      '  ${If} $PeetFirstInstall == 1',
      '    nsis_tauri_utils::RunAsUser "$INSTDIR\\${MAINBINARYNAME}.exe" ""',
      '    Return',
      '  ${EndIf}',
    ].join("\n"));
}

export function signingConfig(env: NodeJS.ProcessEnv) {
  if (!env.PEETMAIL_SIGNING_ENDPOINT && !env.PEETMAIL_SIGNING_ACCOUNT && !env.PEETMAIL_SIGNING_PROFILE) return null;
  if (!/^https:\/\/[a-z0-9-]+\.codesigning\.azure\.net\/?$/.test(env.PEETMAIL_SIGNING_ENDPOINT ?? "") ||
      !env.PEETMAIL_SIGNING_ACCOUNT || !env.PEETMAIL_SIGNING_PROFILE) {
    throw new Error("Configure the Microsoft signing endpoint, account and certificate profile together");
  }
  return {
    Endpoint: env.PEETMAIL_SIGNING_ENDPOINT,
    CodeSigningAccountName: env.PEETMAIL_SIGNING_ACCOUNT,
    CertificateProfileName: env.PEETMAIL_SIGNING_PROFILE,
    ExcludeCredentials: ["EnvironmentCredential", "WorkloadIdentityCredential", "ManagedIdentityCredential",
      "SharedTokenCacheCredential", "VisualStudioCredential", "VisualStudioCodeCredential",
      "AzurePowerShellCredential", "AzureDeveloperCliCredential", "InteractiveBrowserCredential"],
  };
}

async function main() {
  const cli = JSON.parse(readFileSync("node_modules/@tauri-apps/cli/package.json", "utf8")).version;
  const url = `https://raw.githubusercontent.com/tauri-apps/tauri/tauri-cli-v${cli}/crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi`;
  const response = await fetch(url);
  const source = await response.text();
  if (!response.ok || createHash("sha256").update(source).digest("hex") !== templateHash) {
    throw new Error("Unrecognised Tauri installer template. Review the changes before updating the pinned hash.");
  }
  const dir = resolve("src-tauri/target/windows-package");
  mkdirSync(dir, { recursive: true });
  const template = resolve(dir, "installer.nsi");
  writeFileSync(template, firstInstall(source));
  const metadata = signingConfig(process.env);
  let signCommand;
  if (metadata) {
    const config = resolve(dir, "signing.json");
    writeFileSync(config, JSON.stringify(metadata));
    signCommand = { cmd: "signtool.exe", args: [
      "sign", "/fd", "SHA256", "/tr", "http://timestamp.acs.microsoft.com", "/td", "SHA256",
      "/dlib", resolve(dir, "client/bin/x64/Azure.CodeSigning.Dlib.dll"), "/dmdf", config, "%1",
    ] };
  } else {
    console.warn("::warning::Windows publisher signing is not configured. Only the updater signature will be present.");
  }
  writeFileSync(resolve(dir, "bundle.json"), JSON.stringify({ bundle: { windows: { nsis: { template }, signCommand } } }));
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
