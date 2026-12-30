// Themes (docs/user/themes.md): picking one, light and dark, making your own, and that the
// choice reaches the other window and the next start.
import type { Page } from "@playwright/test";
import { test, expect, openSettings, snap } from "./fixtures";
import { openWindow } from "./chatWindow";
import { BUILTIN, palette } from "../../src/lib/themes.ts";

const look = (id: string, which: "dark" | "light") => palette(BUILTIN.find((t) => t.id === id)![which]);
const rgb = (hex: string) => `rgb(${[1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)).join(", ")})`;
const titlebar = (page: Page) => page.getByTestId("titlebar");
const card = (page: Page, id: string) => page.locator(`[data-testid=theme-card][data-theme-id="${id}"]`);

/** The page wears this theme: the title bar's colour, and native controls to match. */
async function expectLook(page: Page, id: string, which: "dark" | "light") {
  await expect(titlebar(page)).toHaveCSS("background-color", rgb(look(id, which).chrome));
  await expect(page.locator("html")).toHaveCSS("color-scheme", which);
}

test("picking a theme changes the app at once, light and dark, and it's still on after a reload", async ({ inbox: page }, testInfo) => {
  await expectLook(page, "charcoal", "dark");
  await openSettings(page, "appearance");
  await expect(page.getByTestId("theme-card")).toHaveCount(BUILTIN.length);
  await card(page, "ember").click();
  await expect(card(page, "ember")).toHaveAttribute("aria-pressed", "true");
  await expectLook(page, "ember", "dark");
  await page.getByTestId("appearance-select").selectOption("light");
  await expectLook(page, "ember", "light");
  await snap(page, testInfo, "ember-light-settings");

  // Painted from the last look at once, and from the saved choice when that's gone.
  await page.reload();
  await expectLook(page, "ember", "light");
  await page.evaluate(() => localStorage.clear());
  await page.reload();
  await expectLook(page, "ember", "light");
  await snap(page, testInfo, "ember-light-inbox");
});

test("matching the system follows it as it changes", async ({ inbox: page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await expectLook(page, "charcoal", "dark");
  await openSettings(page, "appearance");
  await page.getByTestId("appearance-select").selectOption("system");
  await expectLook(page, "charcoal", "light");
  await page.emulateMedia({ colorScheme: "dark" });
  await expectLook(page, "charcoal", "dark");
});

test("themes are commands", async ({ inbox: page }) => {
  await page.keyboard.press("Control+k");
  await page.getByTestId("palette-input").fill("theme moss");
  await page.keyboard.press("Enter");
  await expectLook(page, "moss", "dark");
  await page.keyboard.press("Control+k");
  await page.getByTestId("palette-input").fill("light appearance");
  await page.keyboard.press("Enter");
  await expectLook(page, "moss", "light");
});

test("a theme of your own: made, previewed, changed and deleted", async ({ inbox: page }, testInfo) => {
  await openSettings(page, "appearance");
  await page.getByTestId("theme-new").click();
  await page.getByTestId("theme-name").fill("Night shift");
  await page.getByTestId("color-canvas-hex").fill("#101820");
  await page.getByTestId("color-accent-hex").fill("#f2aa4c");
  const mine = palette({ canvas: "#101820", accent: "#f2aa4c" });
  // Shown while it's being made; Esc puts the old one back and stays in Settings.
  await expect(page.getByTestId("settings")).toBeVisible();
  await expect.poll(() => page.evaluate(() => document.documentElement.style.getPropertyValue("--color-ink-950"))).toBe("#101820");
  await snap(page, testInfo, "theme-editor");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("theme-editor")).toHaveCount(0);
  await expect(page.getByTestId("settings")).toBeVisible();
  await expect.poll(() => page.evaluate(() => document.documentElement.style.getPropertyValue("--color-ink-950"))).toBe("#26262a");

  await page.getByTestId("theme-new").click();
  await page.getByTestId("theme-name").fill("Night shift");
  await page.getByTestId("color-canvas-hex").fill("#101820");
  await page.getByTestId("color-accent-hex").fill("#f2aa4c");
  await page.getByTestId("theme-save").click();
  const own = page.getByTestId("own-themes").getByTestId("theme-card");
  await expect(own).toHaveText(/Night shift/);
  await expect(own).toHaveAttribute("aria-pressed", "true");
  await expect.poll(() => page.evaluate(() => document.documentElement.style.getPropertyValue("--color-accent"))).toBe(mine.accent);

  // A colour that can't be read is called out.
  await page.getByTestId("theme-edit").click();
  await page.getByTestId("theme-more").click();
  await page.getByTestId("color-textMuted-hex").fill("#222222");
  await expect(page.getByTestId("theme-warnings")).toContainText("Dark: Secondary text is hard to read");
  await expect(page.getByTestId("theme-editor")).toHaveAttribute("data-safe", "true"); // still readable itself
  await page.getByTestId("color-textMuted-reset").click();
  await expect(page.getByTestId("theme-warnings")).toHaveCount(0);

  await page.getByTestId("theme-delete").click();
  await page.getByTestId("theme-delete-confirm").click();
  await expect(own).toHaveCount(0);
  await expectLook(page, "charcoal", "dark");
});

test("a pasted theme is shown before it's kept; nonsense is refused", async ({ inbox: page }) => {
  await openSettings(page, "appearance");
  await page.getByTestId("theme-import").click();
  await page.getByTestId("theme-import-text").fill("hello");
  await page.getByTestId("theme-import-add").click();
  await expect(page.getByTestId("theme-error")).toContainText("isn't a theme");
  await page.getByTestId("theme-import-text").fill('{"name":"Gift","dark":{"canvas":"#102030","accent":"#80c0ff"}}');
  await page.getByTestId("theme-import-add").click();
  await expect(page.getByTestId("theme-name")).toHaveValue("Gift");
  await page.getByTestId("theme-save").click();
  await expect(page.getByTestId("own-themes").getByTestId("theme-card")).toHaveText(/Gift/);
  await expect(titlebar(page)).toHaveCSS("background-color", rgb(palette({ canvas: "#102030", accent: "#80c0ff" }).chrome));
});

test("the chat window opens in the theme, and follows a change made in the main one", async ({ inbox: page, app }) => {
  await openSettings(page, "appearance");
  await card(page, "plum").click();
  await page.keyboard.press("Escape");
  const chat = await openWindow(app);
  await expectLook(chat, "plum", "dark");
  await openSettings(page, "appearance");
  await page.getByTestId("appearance-select").selectOption("light");
  await expectLook(chat, "plum", "light");
});

test("typing dark or light in the palette never means the system's", async ({ inbox: page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await page.keyboard.press("Control+k");
  await page.getByTestId("palette-input").fill("dark");
  await page.keyboard.press("Enter");
  await expectLook(page, "charcoal", "dark");
});

test.describe("on a phone", () => {
  test.use({ phone: true });

  test("back leaves the theme editor and puts the colours back, by key and by arrow", async ({ inbox: page }) => {
    const canvas = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--color-ink-950"));
    await openSettings(page, "appearance");
    for (const back of [() => page.keyboard.press("Escape"), () => page.getByTestId("settings-back").click()]) {
      await page.getByTestId("theme-new").click();
      await page.getByTestId("color-canvas-hex").fill("#401020");
      await expect.poll(canvas).toBe("#401020");
      await back();
      await expect(page.getByTestId("theme-editor")).toHaveCount(0);
      await expect(page.getByTestId("theme-new")).toBeVisible(); // Appearance, not the list of pages
      await expect.poll(canvas).toBe("#26262a");
    }
  });
});
