// Guards readability: every text colour of every built-in theme must contrast with every
// surface it's used on, so a palette tweak that hurts legibility fails here.
import { readFileSync, readdirSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { BUILTIN, DEFAULT_THEME, MINIMUMS, SURFACES, TONES, contrast, counterpart, exportTheme, freeName, importTheme, isDark, over, palette, parseHex, problems, startFrom, toHex, toLch } from "./themes";

const looks = BUILTIN.flatMap((t) => (["dark", "light"] as const).map((which) => ({ name: `${t.name} ${which}`, which, look: t[which] })));

/** Cards, the selected row and borders show against the background. */
function expectApart(p: Record<string, string>) {
  for (const [s, min] of Object.entries({ "ink-900": 1.03, "ink-800": 1.17, "ink-700": 1.4, mine: 1.1 })) expect(contrast(p[s], p["ink-950"]), s).toBeGreaterThanOrEqual(min);
}

describe.each(looks)("$name", ({ which, look }) => {
  const p = palette(look);

  it("is the look it says it is", () => {
    expect(isDark(look.canvas)).toBe(which === "dark");
  });

  it("text is readable on every surface", () => {
    for (const [text, min] of Object.entries(MINIMUMS)) {
      for (const surface of SURFACES) expect(contrast(p[text], p[surface]), `${text} on ${surface}`).toBeGreaterThanOrEqual(min);
    }
    expect(problems(look)).toEqual([]);
  });

  it("text on my own chat bubbles is readable, links included", () => {
    expect(contrast(p["ink-100"], p.mine)).toBeGreaterThanOrEqual(7);
    expect(contrast(p["ink-300"], p.mine)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(p.accent, p.mine)).toBeGreaterThanOrEqual(4.5);
  });

  it("errors and warnings are readable on their own background", () => {
    for (const s of ["danger", "warning", "success"]) {
      expect(contrast(p[s], p[`${s}-surface`]), s).toBeGreaterThanOrEqual(4.5);
      expect(contrast(p["ink-100"], p[`${s}-surface`]), s).toBeGreaterThanOrEqual(7);
    }
  });

  it("people's colours work under initials and as a name on a bubble", () => {
    for (let n = 1; n <= TONES; n++) {
      expect(contrast(p.chrome, p[`tone-${n}`]), `tone ${n}`).toBeGreaterThanOrEqual(4.5);
      expect(contrast(p[`tone-${n}`], p["ink-900"]), `tone ${n}`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("text is readable on calendar events and other tints of the accent", () => {
    for (const tint of [0.1, 0.15, 0.25]) {
      for (const text of ["ink-100", "ink-300"]) expect(contrast(p[text], over(p.accent, tint, p["ink-950"])), `${text} on ${tint}`).toBeGreaterThanOrEqual(4.5);
    }
    expect(contrast(p.warning, over(p.accent, 0.1, p["ink-950"]))).toBeGreaterThanOrEqual(4.5);
  });

  it("the surfaces can be told apart", () => expectApart(p));
});

describe("app.css", () => {
  const css = readFileSync(new URL("../app.css", import.meta.url), "utf8");

  it("starts with the default theme's dark palette", () => {
    const inCss = Object.fromEntries([...css.matchAll(/--color-([\w-]+):\s*(#[0-9a-f]{6})/g)].map((m) => [m[1], m[2]]));
    expect(inCss).toEqual(palette(BUILTIN.find((t) => t.id === DEFAULT_THEME)!.dark));
  });
});

describe("a theme from two colours", () => {
  it("colours survive the trip through OKLCH", () => {
    for (const hex of ["#000000", "#ffffff", "#26262a", "#9ca3ff", "#ff0000", "#00ff00"]) expect(toHex(toLch(hex))).toBe(hex);
  });

  it("an accent too faint to read is moved until it reads", () => {
    const look = { canvas: "#ffffff", accent: "#ffe600" };
    expect(contrast(look.accent, look.canvas)).toBeLessThan(1.5);
    expect(problems(look)).toEqual([]);
  });

  it("is readable whatever reasonable background is picked", () => {
    for (const canvas of ["#000000", "#1a0033", "#002200", "#330000", "#ffffff", "#fff0f0", "#eef6ff"]) {
      for (const accent of ["#ff0000", "#00ff00", "#0000ff", "#ffff00", "#808080", "#000000", "#ffffff"]) {
        expect(problems({ canvas, accent }), `${canvas} ${accent}`).toEqual([]);
        expectApart(palette({ canvas, accent }));
      }
    }
  });

  it("colours set by hand are kept, and said to be hard to read", () => {
    const look = { canvas: "#26262a", accent: "#9ca3ff", colors: { textMuted: "#444444" } };
    expect(palette(look)["ink-500"]).toBe("#444444");
    expect(problems(look)).toEqual(["Secondary text is hard to read on the selected row."]);
  });

  it("a mid-grey background, which no text reads well on, is called out", () => {
    expect(problems({ canvas: "#808080", accent: "#ffffff" }).length).toBeGreaterThan(0);
  });

  it("the counterpart of a dark look is light, and the other way round", () => {
    expect(isDark(counterpart({ canvas: "#14232f", accent: "#5cc8e8" }).canvas)).toBe(false);
    expect(isDark(counterpart({ canvas: "#f5fafc", accent: "#0b6e8f" }).canvas)).toBe(true);
  });
});

describe("a new theme", () => {
  it("from a built-in one, its cards follow whatever background is picked next", () => {
    const t = startFrom(BUILTIN[0]);
    expect(t).toMatchObject({ id: "", name: "My Charcoal", dark: { canvas: "#26262a", accent: "#9ca3ff" } });
    const green = palette({ ...t.dark, canvas: "#0f2a18" });
    expect(green["ink-900"]).not.toBe(palette(BUILTIN[0].dark)["ink-900"]);
  });

  it("gets a name nothing else has", () => {
    expect(startFrom(BUILTIN[0], ["Charcoal", "my charcoal"]).name).toBe("My Charcoal 2");
    expect(freeName("x".repeat(60), ["x".repeat(40)])).toBe("x".repeat(36) + " 2");
  });

  it("from one of your own, keeps the colours you set", () => {
    const mine = { id: "x1", name: "Mine", dark: { canvas: "#101820", accent: "#f2aa4c", colors: { border: "#445566" } }, light: { canvas: "#ffffff", accent: "#a05000" } };
    expect(startFrom(mine)).toEqual({ ...mine, id: "", name: "My Mine" });
  });
});

describe("sharing", () => {
  it("what's exported imports the same", () => {
    const { id: _, ...theme } = BUILTIN[0];
    expect(importTheme(exportTheme(BUILTIN[0]))).toEqual(theme);
  });

  it("one look is enough, short colours are fine, and unknown colours are dropped", () => {
    const t = importTheme('{"name":" Mine ","dark":{"canvas":"#123","accent":"ABCDEF","colors":{"border":"#fff","css":"url(x)"}}}');
    expect(t.name).toBe("Mine");
    expect(t.dark).toEqual({ canvas: "#112233", accent: "#abcdef", colors: { border: "#ffffff" } });
    expect(isDark(t.light.canvas)).toBe(false);
  });

  it("says what's wrong with something that isn't a theme", () => {
    expect(() => importTheme("hello")).toThrow("isn't a theme");
    expect(() => importTheme("[]")).toThrow("isn't a theme");
    expect(() => importTheme("{}")).toThrow('"dark" or a "light"');
    expect(() => importTheme('{"dark":{"canvas":"red","accent":"#fff"}}')).toThrow("dark look's canvas");
    expect(() => importTheme('{"dark":{"canvas":"#000","accent":"#fff","colors":{"text":"javascript:1"}}}')).toThrow("text");
  });

  it("reads colours the ways people write them", () => {
    expect(parseHex(" #ABC ")).toBe("#aabbcc");
    expect(parseHex("26262a")).toBe("#26262a");
    expect(parseHex("#26262")).toBeNull();
  });
});

describe("components", () => {
  // A fixed colour that suits a dark theme disappears on a light one. These don't.
  const FIXED_OK: Record<string, string[]> = {
    // White on a solid red, green or amber.
    "lib/components/EventDetails.svelte": ["bg-red-500/90", "bg-red-500", "text-white"],
    "lib/components/Installation.svelte": ["bg-red-800", "text-white"],
    "lib/components/ThreadList.svelte": ["bg-emerald-600", "bg-amber-600", "text-white"],
    // The white page emails are shown on.
    "lib/components/MessageBody.svelte": ["bg-white", "bg-white/90", "#1a1a1f", "#fff", "#d4d4dc", "#555", "#3b4fd8", "#e8e8ee"],
    // Paper.
    "lib/print.ts": ["#000", "#fff", "#999", "#555", "#d4d4dc", "#3b4fd8"],
    "lib/components/PdfPages.svelte": ["bg-white"],
    "lib/findText.ts": ["#ffe37a", "#ff9632", "#1a1a1f"],
    // A JPEG has no transparency.
    "lib/pictures.ts": ["#fff"],
    "lib/components/HtmlView.svelte": ["bg-white", "#1a1a1f", "#fff", "#3b4fd8"],
    // A code to scan is black on white, whatever the theme.
    "lib/components/chat/LinkPhone.svelte": ["bg-white", "#000"],
    // The logo, and the close button's red.
    "lib/components/TitleBar.svelte": ["#bcc1ff", "#8f97ff", "#5d64cc", "#1c1c1f", "#c42b1c", "#da4453"],
    "lib/themes.ts": ["*"],
  };
  const FIXED = /\b(?:bg|text|border|ring|fill|stroke|divide|outline|decoration|accent|caret|from|via|to)-(?:white|(?:red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose|slate|gray|zinc|neutral|stone)-\d+)(?:\/\d+)?|\b(?:text|border|fill|stroke)-black\b|(?<=["'`:\s(,])#(?:[0-9a-f]{6}|[0-9a-f]{3})\b(?=["'`;\s),])/gi;

  it("use the theme's colours, not Tailwind's or their own", () => {
    const src = new URL("..", import.meta.url);
    const found: string[] = [];
    for (const f of readdirSync(src, { recursive: true, encoding: "utf8" }).map((x) => x.replaceAll("\\", "/"))) {
      if (!/\.(svelte|ts)$/.test(f) || f.endsWith(".test.ts")) continue;
      const ok = FIXED_OK[f] ?? [];
      if (ok.includes("*")) continue;
      for (const m of readFileSync(new URL(f, src), "utf8").replace(/^\s*(\/\/|\*|\/\*).*$/gm, "").matchAll(FIXED)) if (!ok.includes(m[0])) found.push(`${f}: ${m[0]}`);
    }
    expect(found).toEqual([]);
  });

  it("an icon button's own colour wins over the shared one", () => {
    const css = readFileSync(new URL("../app.css", import.meta.url), "utf8");
    const unlayered = css.replace(/@layer components \{[\s\S]*?\n\}/, "");
    expect(unlayered.match(/\.icon-btn \{[^}]*\}/)![0]).not.toMatch(/text-|bg-/);
  });
});
