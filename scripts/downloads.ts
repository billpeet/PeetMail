// Generate a static site from the same two feeds the desktop app reads. All
// paths are relative so project Pages URLs and custom domains both work.
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const systems = { windows: "Windows", linux: "Linux" };
const channels = ["stable", "canary"] as const;
type Channel = typeof channels[number];
type System = keyof typeof systems;
type Feed = { version: string; platforms: Record<string, { url: string }> };
const root = fileURLToPath(new URL("../", import.meta.url));

export function download(repo: string, channel: Channel, system: System, feed: Feed) {
  const version = feed.version;
  if (!/^\d+\.\d+\.\d+$/.test(version) && !(channel === "canary" && /^\d+\.\d+\.\d+-canary\.\d+$/.test(version))) {
    throw new Error("Unexpected release version");
  }
  if (channel === "canary" && !version.includes("-canary.")) throw new Error("Expected Canary build");
  const tag = (channel === "stable" ? "v" : "canary-v") + version;
  const file = system === "windows" ? "x64-setup.exe" : "amd64.AppImage";
  const base = `https://github.com/${repo}/releases/download/${tag}/`;
  const asset = feed.platforms[system + "-x86_64"] ?? feed.platforms[system + "-x86_64-appimage"];
  if (!asset) return null;
  const name = `PeetMail_${version}_${file}`;
  // GitHub may change the casing of a repository name. Don't pass arbitrary
  // URLs, tag names or HTML from a remote manifest into a redirect page.
  if (asset.url.slice(0, base.length).toLowerCase() !== base.toLowerCase() || asset.url.slice(base.length) !== name) {
    throw new Error(`Unexpected ${channel} ${system} asset`);
  }
  return base + name;
}

export function buildDownloads(out: string, repo: string, feeds: Record<Channel, Feed>) {
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) throw new Error("Invalid repository");
  mkdirSync(out, { recursive: true });
  copyFileSync(join(root, "src-tauri/icons/source/peetmail.svg"), join(out, "icon.svg"));
  let page = readFileSync(join(root, "downloads/index.html"), "utf8").replaceAll("@repo", repo);
  for (const channel of channels) {
    const feed = feeds[channel];
    for (const system of Object.keys(systems) as System[]) {
      const target = download(repo, channel, system, feed);
      const path = "download/" + (channel === "canary" ? "canary/" : "") + system;
      const dir = join(out, path);
      mkdirSync(dir, { recursive: true });
      const back = channel === "canary" ? "../../../" : "../../";
      const title = `PeetMail for ${systems[system]} · ${channel} ${feed.version}`;
      const body = target
        ? `<meta http-equiv="refresh" content="0;url=${target}"><p><a href="${target}">Download ${title}</a></p>`
        : `<p>This ${channel} release has no ${systems[system]} installer.</p>`;
      writeFileSync(join(dir, "index.html"), `<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>${title}</title>${body}<a href="${back}">All PeetMail downloads</a></html>`);
      const link = target
        ? `<a data-os="${system}" data-testid="download-${channel}-${system}" href="./${path}/"><span>${systems[system]}</span> <small>${system === "linux" ? "AppImage" : "Installer"} · x64</small><b aria-hidden="true">↓</b></a>`
        : `<p data-os="${system}">${systems[system]} <small>Unavailable in this release</small></p>`;
      page = page.replace(`@${channel}-${system}`, link);
    }
    page = page.replace(`@${channel}-version`, feed.version);
  }
  writeFileSync(join(out, "index.html"), page);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const repo = process.env.GITHUB_REPOSITORY ?? "billpeet/PeetMail";
  async function feed(path: string): Promise<Feed> {
    const response = await fetch(`https://github.com/${repo}/releases/${path}/latest.json`, { signal: AbortSignal.timeout(30000) });
    if (!response.ok) throw new Error(`Cannot read ${path} feed: ${response.status}`);
    return await response.json() as Feed;
  }
  buildDownloads(resolve("build-downloads"), repo, {
    stable: await feed("latest/download"), canary: await feed("download/canary"),
  });
}
