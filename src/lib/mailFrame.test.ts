import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { frameDocument, frameSandbox } from "./mailFrame";

const WEBKITGTK = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const WEBVIEW2 = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0";
const ANDROID = "Mozilla/5.0 (Linux; Android 17; Pixel 8 Build/CP1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/146.0.0.0 Mobile Safari/537.36";

describe("the frame mail is shown in", () => {
  it("lets the app's key and click listeners run in WebKit, which needs allow-scripts for it", () => {
    expect(frameSandbox(WEBKITGTK).split(" ")).toEqual(["allow-same-origin", "allow-scripts"]);
  });

  it("stays without scripts where the listeners run anyway", () => {
    expect(frameSandbox(WEBVIEW2)).toBe("allow-same-origin");
    expect(frameSandbox(ANDROID)).toBe("allow-same-origin");
  });

  it("refuses the sender's scripts before anything of theirs", () => {
    const doc = frameDocument("body{}", "<p>Hi</p>");
    expect(doc).toMatch(/^<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="script-src 'none'">/);
    expect(doc.indexOf("Content-Security-Policy")).toBeLessThan(doc.indexOf("<p>Hi</p>"));
  });

  it("is how every frame in the app is made", () => {
    const dir = join(import.meta.dirname, "components");
    const framed = readdirSync(dir, { recursive: true, encoding: "utf8" })
      .filter((f) => f.endsWith(".svelte"))
      .map((f) => ({ f, text: readFileSync(join(dir, f), "utf8") }))
      .filter(({ text }) => text.includes("<iframe"));
    expect(framed.map(({ f }) => f).sort()).toEqual(["HtmlView.svelte", "MessageBody.svelte"]);
    for (const { f, text } of framed) {
      expect(text, f).toContain("sandbox={FRAME_SANDBOX}");
      expect(text, f).toContain("frameDocument(");
      expect(text, f).not.toContain("<!doctype");
    }
  });
});
