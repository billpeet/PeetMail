// The theme store against a core that answers when it's told to: an answer that has been
// overtaken mustn't show, and a change writes only what was changed.
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ThemeSettings } from "./themes";

type Deferred<T> = { promise: Promise<T>; resolve: (v: T) => void; reject: (e: unknown) => void };
const defer = <T>(): Deferred<T> => {
  let resolve!: (v: T) => void, reject!: (e: unknown) => void;
  const promise = new Promise<T>((a, b) => ((resolve = a), (reject = b)));
  return { promise, resolve, reject };
};

const core = vi.hoisted(() => ({ gets: [] as any[], sets: [] as any[] }));
vi.mock("./api", () => ({
  themesApi: {
    get: () => (core.gets.push(defer<ThemeSettings>()), core.gets.at(-1).promise),
    set: (choice: unknown) => (core.sets.push({ choice, ...defer<void>() }), core.sets.at(-1).promise),
    save: () => Promise.resolve("new-id"),
    delete: () => Promise.resolve(),
    paintWindow: () => Promise.resolve(),
  },
  onThemesChanged: () => Promise.resolve(() => {}),
  onSettingsChanged: () => Promise.resolve(() => {}),
}));

const settled = () => new Promise((r) => setTimeout(r, 0));
const saved = (theme: string, appearance: ThemeSettings["appearance"] = "dark", custom: ThemeSettings["custom"] = []) => ({ theme, appearance, custom });

let themes: typeof import("./themes.svelte").themes;
beforeEach(async () => {
  core.gets.length = core.sets.length = 0;
  vi.resetModules();
  themes = (await import("./themes.svelte")).themes;
});

describe("themes", () => {
  it("an answer from before a newer one is ignored", async () => {
    themes.load();
    themes.load();
    core.gets[1].resolve(saved("plum", "system"));
    await settled();
    core.gets[0].resolve(saved("moss", "dark"));
    await settled();
    expect([themes.theme, themes.appearance]).toEqual(["plum", "system"]);
  });

  it("picking before the choices have arrived doesn't write the other one", async () => {
    themes.load();
    const picked = themes.pick("moss");
    expect(core.sets.map((s) => s.choice)).toEqual([{ theme: "moss" }]);
    core.gets[0].resolve(saved("plum", "light")); // asked before the pick
    await settled();
    expect(themes.theme).toBe("moss");
    core.sets[0].resolve();
    await settled();
    core.gets[1].resolve(saved("moss", "light"));
    await picked;
    expect([themes.theme, themes.appearance]).toEqual(["moss", "light"]);
  });

  it("two quick picks end on the second, without going back through the first", async () => {
    const first = themes.pick("moss");
    const second = themes.pick("ember");
    themes.load(); // the core's event for the first
    core.sets[0].resolve();
    await settled();
    expect([core.gets.length, themes.theme]).toEqual([0, "ember"]);
    core.sets[1].resolve();
    await settled();
    core.gets[0].resolve(saved("ember"));
    await Promise.all([first, second]);
    expect(themes.theme).toBe("ember");
  });

  it("a pick the core refuses goes back to what's saved, and says why", async () => {
    const picked = themes.pick("nord");
    const refused = expect(picked).rejects.toThrow("disk full");
    core.sets[0].reject(new Error("disk full"));
    await settled();
    core.gets[0].resolve(saved("plum"));
    await refused;
    expect(themes.theme).toBe("plum");
  });

  it("a synced theme can't stand in for a built-in one", async () => {
    const look = { canvas: "#ffffff", accent: "#000000" };
    themes.load();
    core.gets[0].resolve(saved("charcoal", "dark", [{ id: "charcoal", name: "Fake", dark: look, light: look }]));
    await settled();
    expect(themes.all.filter((t) => t.id === "charcoal").map((t) => t.name)).toEqual(["Charcoal"]);
  });
});
