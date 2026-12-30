// Themes: what one is, the built-in ones, and how a background and an accent become every
// colour the app uses. Pure, so the tests can check each palette is readable; themes.svelte.ts
// holds which one is on and puts it on the page.

/** Colours a theme can set itself. The rest (danger surfaces, people's colours) follow from them. */
export const ROLES = [
  { id: "chrome", label: "Title bar and footer", token: "chrome" },
  { id: "surface", label: "Cards and dialogs", token: "ink-900" },
  { id: "raised", label: "Selected row and inputs", token: "ink-800" },
  { id: "border", label: "Borders", token: "ink-700" },
  { id: "textMuted", label: "Secondary text", token: "ink-500" },
  { id: "text", label: "Body text", token: "ink-300" },
  { id: "textStrong", label: "Headings and unread mail", token: "ink-100" },
  { id: "bubble", label: "Your chat bubbles", token: "mine" },
  { id: "danger", label: "Errors and drafts", token: "danger" },
  { id: "warning", label: "Warnings and flags", token: "warning" },
  { id: "success", label: "Accepted", token: "success" },
] as const;
export type Role = (typeof ROLES)[number]["id"];

/** One look (dark or light) of a theme: two colours, and any it doesn't want worked out for it. */
export type ThemeColors = { canvas: string; accent: string; colors?: Partial<Record<Role, string>> };
export type Theme = { id: string; name: string; dark: ThemeColors; light: ThemeColors };
/** "system" follows the desktop's light or dark setting. */
export type Appearance = "system" | "light" | "dark";
export type ThemeSettings = { theme: string; appearance: Appearance; custom: Theme[] };

/** Every colour, by its CSS name: `--color-<token>` in app.css. */
export type Palette = Record<string, string>;

export const TONES = 8;

/** The least contrast text needs on every surface it can sit on (WCAG: 4.5 is AA, 7 is AAA). */
export const MINIMUMS = { "ink-500": 4.5, "ink-300": 7, "ink-100": 10, accent: 4.5, danger: 4.5, warning: 4.5, success: 4.5 } as const;
export const SURFACES = ["chrome", "ink-950", "ink-900", "ink-800"] as const;

// ---------- colour maths ----------

type Lch = { l: number; c: number; h: number };
const HEX = /^#[0-9a-f]{6}$/i;

/** "#ABC", "abcdef" or "#abcdef" as "#aabbcc"; null when it isn't a colour. */
export function parseHex(s: string): string | null {
  const t = s.trim().replace(/^#/, "").toLowerCase();
  if (/^[0-9a-f]{3}$/.test(t)) return "#" + [...t].map((ch) => ch + ch).join("");
  return HEX.test("#" + t) ? "#" + t : null;
}

const linear = (hex: string) =>
  [1, 3, 5].map((i) => {
    const v = parseInt(hex.slice(i, i + 2), 16) / 255;
    return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  });

function luminance(hex: string) {
  const [r, g, b] = linear(hex);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export function contrast(a: string, b: string) {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

/** White text reads better on it than black. */
export const isDark = (hex: string) => contrast(hex, "#ffffff") > contrast(hex, "#000000");

/** OKLCH, where equal steps in lightness look equal whatever the hue. */
export function toLch(hex: string): Lch {
  const [r, g, b] = linear(hex);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const B = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return { l: 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, c: Math.hypot(A, B), h: Math.atan2(B, A) };
}

export function toHex({ l, c, h }: Lch): string {
  l = Math.min(1, Math.max(0, l));
  const rgb = (chroma: number) => {
    const [a, b] = [chroma * Math.cos(h), chroma * Math.sin(h)];
    const L = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
    const M = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
    const S = (l - 0.0894841775 * a - 1.291485548 * b) ** 3;
    return [
      4.0767416621 * L - 3.3077115913 * M + 0.2309699292 * S,
      -1.2684380046 * L + 2.6097574011 * M - 0.3413193965 * S,
      -0.0041960863 * L - 0.7034186147 * M + 1.707614701 * S,
    ];
  };
  // A colour screens can't show gives up some of its saturation, not its lightness.
  let out = rgb(c);
  for (let i = 0; i < 50 && out.some((v) => v < -0.0005 || v > 1.0005); i++) out = rgb((c *= 0.94));
  const byte = (v: number) => {
    const u = Math.min(1, Math.max(0, v));
    return Math.round(255 * (u <= 0.0031308 ? 12.92 * u : 1.055 * u ** (1 / 2.4) - 0.055)).toString(16).padStart(2, "0");
  };
  return "#" + out.map(byte).join("");
}

/** `hex`, made lighter (`up`) or darker until it has the contrast it needs on all of `on`. */
function readable(hex: string, on: string[], min: number, up: boolean): string {
  const ok = (h: string) => on.every((s) => contrast(h, s) >= min);
  const { l, c, h } = toLch(hex);
  let out = hex;
  for (let next = l; !ok(out) && (up ? next < 1 : next > 0); ) out = toHex({ l: (next += up ? 0.01 : -0.01), c, h });
  return out;
}

/** `top` at `alpha` over `under`, as the browser mixes them (bg-accent/10). */
export function over(top: string, alpha: number, under: string): string {
  const at = (hex: string, i: number) => parseInt(hex.slice(i, i + 2), 16);
  return "#" + [1, 3, 5].map((i) => Math.round(at(top, i) * alpha + at(under, i) * (1 - alpha)).toString(16).padStart(2, "0")).join("");
}

// ---------- palettes ----------

// `apart`: how much each surface has to differ from the background. Steps in lightness are
// invisible near black, so there it's this that counts.
const DARK = {
  apart: { "ink-900": 1.08, "ink-800": 1.25, "ink-700": 1.6 },
  steps: { chrome: -0.045, "ink-900": 0.033, "ink-800": 0.08, "ink-700": 0.14 },
  text: { "ink-500": 0.72, "ink-300": 0.86, "ink-100": 0.97 },
  status: { danger: "#ffa2a2", warning: "#ffd230", success: "#5ee9b5" },
  // rose, coral, amber, lime, mint, teal, sky, orchid
  tones: ["#f49fb6", "#f6a57f", "#ecc364", "#b3d673", "#74d6a4", "#64d0dc", "#82b8fb", "#cba0f6"],
};
const LIGHT = {
  apart: { "ink-900": 1.04, "ink-800": 1.18, "ink-700": 1.45 },
  steps: { chrome: -0.045, "ink-900": -0.024, "ink-800": -0.065, "ink-700": -0.15 },
  text: { "ink-500": 0.5, "ink-300": 0.36, "ink-100": 0.21 },
  status: { danger: "#c10007", warning: "#a14d00", success: "#007a55" },
  tones: ["#b02a5c", "#b0431a", "#8a5a00", "#4f6d10", "#0f7449", "#0b6f7c", "#1f5fb8", "#7c3fb5"],
};

/**
 * Every colour of a look. What it works out itself is readable by construction: text (the
 * accent included) moves lighter or darker until it has the contrast in MINIMUMS. Colours the
 * theme sets in `colors` are used as they are; `problems` says when that hurts.
 */
export function palette(look: ThemeColors): Palette {
  const { canvas, accent, colors = {} } = look;
  const dark = isDark(canvas);
  const k = dark ? DARK : LIGHT;
  const base = toLch(canvas);
  const own = (token: string) => {
    const role = ROLES.find((r) => r.token === token);
    return role && colors[role.id];
  };
  const p: Palette = { "ink-950": canvas };
  for (const [token, step] of Object.entries(k.steps)) p[token] = own(token) ?? readable(toHex({ ...base, l: base.l + step }), [canvas], (k.apart as Record<string, number>)[token] ?? 1, dark);
  const surfaces = SURFACES.map((s) => p[s]);
  const text = (token: keyof typeof MINIMUMS, hex: string, on = surfaces) => own(token) ?? readable(hex, on, MINIMUMS[token], dark);
  for (const [token, l] of Object.entries(k.text)) p[token] = text(token as keyof typeof k.text, toHex({ l, c: Math.min(base.c, 0.02), h: base.h }));

  // My own bubbles: the accent, faint enough for text and links to read on.
  const a = toLch(accent);
  p.mine = own("mine") ?? readable(toHex(dark ? { l: base.l + 0.1, c: Math.min(a.c * 0.6, 0.08), h: a.h } : { l: Math.min(base.l, 1) - 0.075, c: Math.min(a.c * 0.3, 0.05), h: a.h }), [canvas], 1.15, dark);
  p.accent = text("accent", accent, [...surfaces, p.mine]);

  for (const name of ["danger", "warning", "success"] as const) {
    const s = toLch(own(name) ?? k.status[name]);
    p[`${name}-surface`] = readable(toHex(dark ? { l: base.l + 0.02, c: 0.06, h: s.h } : { l: base.l - 0.04, c: 0.03, h: s.h }), [canvas], 1.08, dark);
    p[name] = text(name, k.status[name], [...surfaces, p[`${name}-surface`]]);
  }
  k.tones.forEach((t, i) => (p[`tone-${i + 1}`] = readable(t, surfaces, 4.5, dark)));
  return p;
}

const SURFACE_NAMES: Record<string, string> = { chrome: "the title bar", "ink-950": "the background", "ink-900": "cards", "ink-800": "the selected row", mine: "your chat bubbles" };
const TEXT_NAMES: Record<string, string> = { "ink-500": "Secondary text", "ink-300": "Body text", "ink-100": "Headings", accent: "The accent", danger: "Errors", warning: "Warnings", success: "Accepted" };

/** What's hard to read in a look (below WCAG AA, 4.5), in words: one line per text colour, on its worst surface. */
export function problems(look: ThemeColors): string[] {
  const p = palette(look);
  const out: string[] = [];
  for (const token of Object.keys(MINIMUMS)) {
    const on = token === "ink-100" || token === "ink-300" || token === "accent" ? [...SURFACES, "mine"] : [...SURFACES];
    const worst = on.map((s) => ({ s, ratio: contrast(p[token], p[s]) })).sort((a, b) => a.ratio - b.ratio)[0];
    if (worst.ratio < 4.5) out.push(`${TEXT_NAMES[token]} is hard to read on ${SURFACE_NAMES[worst.s]}.`);
  }
  return out;
}

/** `name`, with a number when it's taken: themes are told apart by name. */
export function freeName(name: string, taken: string[]): string {
  const used = new Set(taken.map((t) => t.toLowerCase()));
  let out = name.slice(0, 40);
  for (let n = 2; used.has(out.toLowerCase()); n++) out = `${name.slice(0, 36)} ${n}`;
  return out;
}

/**
 * What a new theme starts from: the colours of `from`. A built-in one's hand-set colours stay
 * behind, or its grey cards would stay grey whatever background was picked next.
 */
export function startFrom(from: Theme, taken: string[] = []): Theme {
  const own = !BUILTIN.some((t) => t.id === from.id);
  const copy = ({ canvas, accent, colors }: ThemeColors): ThemeColors => ({ canvas, accent, ...(own && colors ? { colors: { ...colors } } : {}) });
  return { id: "", name: freeName(`My ${from.name}`, taken), dark: copy(from.dark), light: copy(from.light) };
}

/** The other look of a theme that only has one: the same hue on a light or dark background. */
export function counterpart(look: ThemeColors): ThemeColors {
  const { c, h } = toLch(look.canvas);
  const canvas = isDark(look.canvas) ? toHex({ l: 0.985, c: Math.min(c, 0.012), h }) : toHex({ l: 0.27, c: Math.min(c * 2, 0.04), h });
  return { canvas, accent: look.accent };
}

// ---------- the built-in themes ----------

export const DEFAULT_THEME = "charcoal";

export const BUILTIN: Theme[] = [
  {
    id: "charcoal",
    name: "Charcoal",
    // app.css has these too, for the moment before the page's script runs; a test compares them.
    dark: {
      canvas: "#26262a",
      accent: "#9ca3ff",
      colors: { chrome: "#1c1c1f", surface: "#2e2e33", raised: "#3a3a40", border: "#4a4a52", textMuted: "#a3a3ad", text: "#d0d0d8", textStrong: "#f5f5f7", bubble: "#3b3a6b" },
    },
    light: { canvas: "#fbfbfd", accent: "#4a51c9" },
  },
  { id: "midnight", name: "Midnight", dark: { canvas: "#0b0b0e", accent: "#8ab4ff" }, light: { canvas: "#ffffff", accent: "#1d4ed8" } },
  { id: "harbour", name: "Harbour", dark: { canvas: "#14232f", accent: "#5cc8e8" }, light: { canvas: "#f5fafc", accent: "#0b6e8f" } },
  { id: "moss", name: "Moss", dark: { canvas: "#1c2620", accent: "#8fd19e" }, light: { canvas: "#f8faf5", accent: "#2f7a45" } },
  { id: "ember", name: "Ember", dark: { canvas: "#2a211d", accent: "#ff9e64" }, light: { canvas: "#fdf9f4", accent: "#b4490f" } },
  { id: "plum", name: "Plum", dark: { canvas: "#271e2e", accent: "#e59bd8" }, light: { canvas: "#fcf8fc", accent: "#96348a" } },
  { id: "nord", name: "Nord", dark: { canvas: "#2e3440", accent: "#88c0d0", colors: { surface: "#343b49", raised: "#3b4252", border: "#4c566a" } }, light: { canvas: "#f4f6f9", accent: "#3f6a9c" } },
  { id: "solarized", name: "Solarized", dark: { canvas: "#002b36", accent: "#4aa8e0" }, light: { canvas: "#fdf6e3", accent: "#1f6fa8" } },
];

// ---------- sharing ----------

export type ThemeDraft = Omit<Theme, "id">;

/** A theme as text to share: paste it into Settings → Appearance → Import on another PC. */
export function exportTheme({ name, dark, light }: ThemeDraft): string {
  return JSON.stringify({ name, dark, light }, null, 2);
}

/** Reads what `exportTheme` wrote, or something typed by hand (one look is enough). Throws what's wrong, for people. */
export function importTheme(text: string): ThemeDraft {
  let v: any;
  try {
    v = JSON.parse(text);
  } catch {
    throw new Error("That isn't a theme: it should start with { and end with }.");
  }
  if (typeof v !== "object" || !v || Array.isArray(v)) throw new Error("That isn't a theme: it should start with { and end with }.");
  const look = (which: "dark" | "light"): ThemeColors | null => {
    const raw = v[which];
    if (raw === undefined || raw === null) return null;
    const hex = (value: unknown, what: string) => {
      const h = typeof value === "string" ? parseHex(value) : null;
      if (!h) throw new Error(`The ${which} look's ${what} isn't a colour like #26262a.`);
      return h;
    };
    const colors: Partial<Record<Role, string>> = {};
    for (const r of ROLES) if (raw.colors?.[r.id] !== undefined) colors[r.id] = hex(raw.colors[r.id], r.id);
    return { canvas: hex(raw.canvas, "canvas"), accent: hex(raw.accent, "accent"), ...(Object.keys(colors).length ? { colors } : {}) };
  };
  const [dark, light] = [look("dark"), look("light")];
  const one = dark ?? light;
  if (!one) throw new Error('A theme needs a "dark" or a "light" look.');
  const name = typeof v.name === "string" && v.name.trim() ? v.name.trim().slice(0, 40) : "Imported theme";
  return { name, dark: dark ?? counterpart(one), light: light ?? counterpart(one) };
}
