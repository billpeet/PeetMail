// Which theme is on, and putting its colours on the page. Each window (mail, chat) has one of
// these; the choices live in the core (src-tauri/src/themes.rs), which tells every window
// when they change. What a theme is, and how its colours are worked out: themes.ts.
import { onSettingsChanged, onThemesChanged, themesApi } from "./api";
import { BUILTIN, DEFAULT_THEME, isDark, palette, type Appearance, type Palette, type Theme, type ThemeColors } from "./themes";

/** Both looks as they were last painted, for app.html to put up before the app has started. */
const PAINTED = "peetmail-theme";

class Themes {
  theme = $state(DEFAULT_THEME);
  appearance = $state<Appearance>("dark");
  /** The user's own. */
  custom = $state.raw<Theme[]>([]);
  /** The choices have arrived. Until then the page keeps what app.html painted. */
  loaded = $state(false);
  /** Colours being tried in the theme editor, instead of the chosen theme's. */
  preview = $state.raw<ThemeColors | null>(null);
  #systemDark = $state(true);

  all = $derived([...BUILTIN, ...this.custom]);
  /** The chosen theme. One this PC doesn't have (deleted on another, or not synced yet) shows as the default. */
  current = $derived(this.all.find((t) => t.id === this.theme) ?? BUILTIN[0]);
  dark = $derived(this.appearance === "system" ? this.#systemDark : this.appearance === "dark");

  /** Loads the choices and follows them. Returns the function that stops. */
  init() {
    const system = matchMedia("(prefers-color-scheme: dark)");
    const follow = () => (this.#systemDark = system.matches);
    follow();
    system.addEventListener("change", follow);
    const listening = [
      onThemesChanged(() => this.load()),
      // Settings sync brought another PC's choice.
      onSettingsChanged((keys) => keys.some((k) => k === "theme" || k === "appearance" || k.startsWith("theme:")) && this.load()),
    ];
    this.load();
    return () => {
      system.removeEventListener("change", follow);
      listening.forEach((l) => l.then((stop) => stop()));
    };
  }

  /** Changes on their way to the core. An answer from before one of them is out of date. */
  #saving = 0;
  #asked = 0;

  async load() {
    if (this.#saving) return; // it loads when they're done
    const asked = ++this.#asked;
    try {
      const s = await themesApi.get();
      if (asked !== this.#asked || this.#saving) return;
      this.theme = s.theme;
      this.appearance = s.appearance;
      // The app's own themes keep their ids, whatever a synced one says.
      this.custom = s.custom.filter((t) => !BUILTIN.some((b) => b.id === t.id));
      this.loaded = true;
    } catch (e) {
      console.error("themes", e);
    }
  }

  /** Runs a change, then shows what the core has: the change, or what was there if it failed. */
  async #change<T>(run: () => Promise<T>): Promise<T> {
    this.#saving++;
    try {
      return await run();
    } finally {
      this.#saving--;
      await this.load();
    }
  }

  /** Paints the page. Called from an effect in the layout, so it runs on every change. */
  apply() {
    if (this.preview) {
      this.#paint(palette(this.preview), false);
      return;
    }
    if (!this.loaded) return;
    const looks = { dark: palette(this.current.dark), light: palette(this.current.light) };
    this.#paint(this.dark ? looks.dark : looks.light, true);
    try {
      const painted = (colors: Palette) => ({ scheme: scheme(colors), colors });
      localStorage.setItem(PAINTED, JSON.stringify({ appearance: this.appearance, dark: painted(looks.dark), light: painted(looks.light) }));
    } catch {
      // Only costs a flash of the default theme at the next start.
    }
  }

  #painting: Promise<unknown> = Promise.resolve();

  #paint(p: Palette, keep: boolean) {
    const root = document.documentElement;
    for (const [token, hex] of Object.entries(p)) root.style.setProperty(`--color-${token}`, hex);
    root.style.colorScheme = scheme(p);
    // One at a time: the core runs these side by side, and the last one has to win.
    this.#painting = this.#painting.then(() => themesApi.paintWindow(p["ink-950"], isDark(p["ink-950"]), keep)).catch((e) => console.error("themes", e));
  }

  // Shown at once, then confirmed.
  async pick(theme: string) {
    this.theme = theme;
    await this.#change(() => themesApi.set({ theme }));
  }

  async setAppearance(appearance: Appearance) {
    this.appearance = appearance;
    await this.#change(() => themesApi.set({ appearance }));
  }

  /** Saves one of the user's own and turns it on. */
  async save(theme: Theme) {
    return this.#change(async () => {
      const id = await themesApi.save(theme);
      await themesApi.set({ theme: id });
      return id;
    });
  }

  async remove(id: string) {
    await this.#change(() => themesApi.delete(id));
  }
}

const scheme = (p: Palette) => (isDark(p["ink-950"]) ? "dark" : "light");

export const themes = new Themes();
