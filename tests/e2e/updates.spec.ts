import { test, expect, openSettings } from "./fixtures";
import { join } from "node:path";
import { killTree, launchApp } from "../harness/app.ts";
import { readFile, writeFile } from "node:fs/promises";
import { SIGNED_VERSION } from "../harness/fake-update.ts";
import type { Page } from "@playwright/test";

/** What the app "installed" (PEETMAIL_FAKE_UPDATE_INSTALL), or null (also while it's still being written). */
const installed = (path: string) =>
  readFile(path, "utf8").then((t) => JSON.parse(t) as { version: string; bytes: number }).catch(() => null);

async function openUpdates(page: Page) {
  await openSettings(page, "updates");
  await expect(page.getByTestId("update-status")).toBeVisible();
}

test("without an update feed, updates are off and say so", async ({ inbox: page }) => {
  await openUpdates(page);
  await expect(page.getByTestId("update-status")).toHaveAttribute("data-state", "disabled");
  await expect(page.getByTestId("update-status")).toHaveText("Updates aren't available in this build.");
  await expect(page.getByTestId("update-check")).toBeDisabled();
  await expect(page.getByTestId("app-version")).toHaveText(/^\d+\.\d+\.\d+/);
});

test.describe("with update feeds", () => {
  test.use({ withUpdates: true });

  test.describe("background check", () => {
    test.use({ updateFirstCheckSecs: 1, updateFeed: { stable: { version: SIGNED_VERSION, notes: "Faster search" } } });

    test("a newer stable release downloads by itself, verified, and Ctrl+Shift+U installs it", async ({ inbox: page, updates }) => {
      const ready = page.getByTestId("update-ready");
      await expect(ready).toContainText(`${SIGNED_VERSION} is ready`, { timeout: 15_000 });
      expect(updates.feedRequests("canary")).toBe(0);

      // It's a binding, so it shows in the shortcut overlay.
      await page.keyboard.press("?");
      await expect(page.getByTestId("shortcut-help")).toContainText("Restart to update");
      await page.keyboard.press("Escape");

      await page.keyboard.press("Control+Shift+U");
      await expect.poll(() => installed(updates.installedPath)).toEqual({ version: SIGNED_VERSION, bytes: expect.any(Number) });
    });
  });

  test("Check now: up to date, then a release appears", async ({ inbox: page, updates }) => {
    await openUpdates(page);
    await expect(page.getByTestId("update-status")).toHaveAttribute("data-state", "idle");
    await page.getByTestId("update-check").click();
    await expect(page.getByTestId("update-status")).toHaveText("Up to date.");

    updates.publish("stable", { version: SIGNED_VERSION });
    await page.getByTestId("update-check").click();
    await expect(page.getByTestId("update-status")).toHaveText(`${SIGNED_VERSION} is ready. Restart to update.`);
    await page.getByTestId("update-install").click();
    await expect.poll(() => installed(updates.installedPath)).toMatchObject({ version: SIGNED_VERSION });
  });

  test("switching to canary checks the canary feed and finds its build", async ({ inbox: page, updates }) => {
    updates.publish("canary", { version: SIGNED_VERSION });
    await openUpdates(page);
    await page.getByTestId("update-channel").selectOption("canary");
    await expect(page.getByTestId("update-status")).toHaveText(`${SIGNED_VERSION} is ready. Restart to update.`);
    expect(updates.feedRequests("canary")).toBeGreaterThan(0);
    expect(updates.feedRequests("stable")).toBe(0);

    // The choice sticks, and going back drops the canary download.
    await page.getByTestId("update-channel").selectOption("stable");
    await expect(page.getByTestId("update-status")).toHaveText("Up to date.");
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("update-ready")).toHaveCount(0);
  });

  test("cancelling a slow check ignores its eventual result", async ({ inbox: page, updates }) => {
    updates.publish("stable", { version: SIGNED_VERSION, delayMs: 1000 });
    await openUpdates(page);
    await page.getByTestId("update-check").click();
    await page.getByTestId("update-stop").click();
    await expect(page.getByTestId("update-status")).toHaveAttribute("data-state", "idle");
    await page.waitForTimeout(1200);
    expect(updates.requests).not.toContain("/payload.bin");
  });

  test("switching channel mid-check drops the old channel's result", async ({ inbox: page, updates }) => {
    updates.publish("stable", { version: SIGNED_VERSION, delayMs: 1500 });
    await openUpdates(page);
    await page.getByTestId("update-check").click();
    await expect(page.getByTestId("update-status")).toHaveText("Checking…");
    await page.getByTestId("update-channel").selectOption("canary");

    // Canary has nothing; the slow stable answer must not land as "ready".
    await expect(page.getByTestId("update-status")).toHaveText("Waiting for the next build on this channel.", { timeout: 10_000 });
    expect(updates.feedRequests("canary")).toBeGreaterThan(0);
    await page.waitForTimeout(500);
    await expect(page.getByTestId("update-status")).toHaveText("Waiting for the next build on this channel.");
    await expect(page.getByTestId("update-channel")).toHaveValue("canary");
  });

  test("a download whose signature doesn't match is refused", async ({ inbox: page, updates }) => {
    updates.publish("stable", { version: SIGNED_VERSION, tampered: true });
    await openUpdates(page);
    await page.getByTestId("update-check").click();
    await expect(page.getByTestId("update-status")).toHaveAttribute("data-state", "error");
    await expect(page.getByTestId("update-status")).toContainText(/signature/i);
    expect(updates.requests).toContain("/tampered.bin");
    await expect(page.getByTestId("update-install")).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("update-ready")).toHaveCount(0);
  });

  test("a manifest can't pass an old signed build off as a newer version", async ({ inbox: page, updates }) => {
    // Validly signed bytes, but signed for SIGNED_VERSION, not the version announced.
    updates.publish("stable", { version: "9.9.1" });
    await openUpdates(page);
    await page.getByTestId("update-check").click();
    await expect(page.getByTestId("update-status")).toHaveAttribute("data-state", "error");
    await expect(page.getByTestId("update-status")).toContainText(`signed for version ${SIGNED_VERSION}`);
    await expect(page.getByTestId("update-install")).toHaveCount(0);
  });

  test("keeps a staged download across launches and refuses altered bytes before installation", async ({ inbox: page, app, fake, updates }) => {
    updates.publish("stable", { version: SIGNED_VERSION });
    await openUpdates(page);
    await page.getByTestId("update-check").click();
    await expect(page.getByTestId("update-install")).toBeVisible();
    await app.browser.close().catch(() => {});
    killTree(app.proc.pid);
    const again = await launchApp({ fake, dataDir: app.dataDir, extraEnv: {
      PEETMAIL_UPDATE_URL: updates.url, PEETMAIL_FAKE_UPDATE_INSTALL: updates.installedPath,
    } });
    try {
      await expect(again.page.getByTestId("update-ready")).toBeVisible({ timeout: 15_000 });
      expect(updates.requests.filter(p => p === "/payload.bin")).toHaveLength(1);
      await writeFile(join(app.dataDir, "updates", "package"), "broken");
      await again.page.getByTestId("update-ready").click();
      await expect(again.page.getByTestId("update-retry")).toBeVisible();
      expect(await installed(updates.installedPath)).toBeNull();
      await again.page.getByTestId("update-retry").click();
      await expect(again.page.getByTestId("update-ready")).toBeVisible();
    } finally {
      await again.browser.close().catch(() => {});
      killTree(again.proc.pid);
    }
  });

  test("manual downloads and cancelling a pending switch", async ({ inbox: page, updates }) => {
    updates.publish("canary", { version: SIGNED_VERSION });
    await openUpdates(page);
    await page.getByTestId("update-automatic").uncheck();
    await expect(page.getByTestId("update-metered")).toBeDisabled();
    await page.getByTestId("update-channel").selectOption("canary");
    await expect(page.getByTestId("update-status")).toHaveAttribute("data-state", "available");
    expect(updates.requests).not.toContain("/payload.bin");
    await page.getByTestId("update-check").click();
    await expect(page.getByTestId("update-install")).toHaveText("Restart to switch");
    await page.getByTestId("update-cancel").click();
    await expect(page.getByTestId("update-channel")).toHaveValue("stable");
    await expect(page.getByTestId("update-install")).toHaveCount(0);
  });

  test.describe("returning from Canary", () => {
    test.use({ appEnv: { PEETMAIL_TEST_CANARY: "1" } });

    test("waits for signed compatibility and checks it before downloading older Stable", async ({ inbox: page, updates }) => {
      updates.publish("stable", { version: "0.1.0" });
      await openUpdates(page);
      await page.getByTestId("update-channel").selectOption("stable");
      await expect(page.getByTestId("update-status")).toHaveAttribute("data-state", "waiting");
      updates.publish("stable", { version: "0.1.0", compatibility: "tampered" });
      await page.getByTestId("update-check").click();
      await expect(page.getByTestId("update-status")).toContainText("compatibility signature");
      expect(updates.requests).not.toContain("/payload.bin");
      updates.publish("stable", { version: "0.1.0", compatibility: "valid" });
      await page.getByTestId("update-check").click();
      await expect(page.getByTestId("update-install")).toHaveText("Restart to switch");
      await page.getByTestId("update-install").click();
      await expect.poll(() => installed(updates.installedPath)).toMatchObject({ version: "0.1.0" });
    });
  });

  test.describe("while sending", () => {
    test.use({ undoSendSecs: 30, updateFirstCheckSecs: 1, updateFeed: { stable: { version: SIGNED_VERSION } } });

    test("won't restart with a draft open or a message in its undo window", async ({ inbox: page, updates }) => {
      await expect(page.getByTestId("update-ready")).toBeVisible({ timeout: 15_000 });

      await page.keyboard.press("c");
      await page.getByTestId("compose-to").fill("priya@fabrikam.io");
      await page.getByTestId("compose-subject").fill("Before the update");
      await page.keyboard.press("Control+Shift+U");
      await expect(page.getByTestId("toast")).toContainText("Send or close your draft first");

      await page.keyboard.press("Control+Enter");
      await expect(page.getByTestId("composer")).toHaveCount(0);
      await page.keyboard.press("Control+Shift+U");
      await expect(page.getByTestId("toast")).toContainText("A message is still sending");
      expect(await installed(updates.installedPath)).toBeNull();
    });
  });
});
