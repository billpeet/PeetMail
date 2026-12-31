// Tiling desktops (Hyprland, Sway) pick the window's size themselves (lib.rs, min_size), so the
// desktop layout has to work well below the 900x560 a window can be dragged to elsewhere.

import { test, expect, row, snap } from "./fixtures";

for (const [name, windowSize] of Object.entries({
  "half a laptop screen": { width: 707, height: 854 },
  "a quarter of one": { width: 707, height: 420 },
})) {
  test.describe(name, () => {
    test.use({ windowSize });

    test("an open conversation, the split view and every button fit", async ({ inbox: page }, testInfo) => {
      await row(page, "conv-plain").click();
      await expect(page.getByTestId("reader")).toHaveAttribute("data-conversation-id", "conv-plain");
      for (const id of ["header-compose", "header-search", "toggle-layout"]) {
        const box = (await page.getByTestId(id).boundingBox())!;
        expect(box.x + box.width, id).toBeLessThanOrEqual(windowSize.width);
      }
      await expect(page.getByTestId("reader-position")).toBeVisible();
      await snap(page, testInfo, "tile-reader");

      await page.keyboard.press("Escape");
      await page.keyboard.press("v");
      await expect(page.getByTestId("main")).toHaveAttribute("data-layout", "preview");
      await expect(page.getByTestId("reader")).toBeVisible();
      expect((await page.getByTestId("preview-pane").boundingBox())!.width).toBeGreaterThan(280);
      await expect(page.getByTestId("reader-position")).toBeHidden();
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(windowSize.width);
      await snap(page, testInfo, "tile-split");

      // The rail scrolls when it's too tall, without scrollbars over its icons.
      expect(await page.getByTestId("rail").evaluate((e) => [e.clientWidth, e.scrollWidth])).toEqual([47, 47]);
    });
  });
}
