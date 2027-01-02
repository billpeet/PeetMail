// PCs, a sync server and a chat bridge, for the tests of that.
import { DatabaseSync } from "node:sqlite";
import type { Page } from "@playwright/test";
import { expect, openSettings, test, waitForSyncIdle } from "./fixtures";
import { launchApp, signIn, type LaunchedApp } from "../harness/app.ts";
import { startChatBridge } from "../harness/chat-bridge.ts";
import { startFakeSignal } from "../harness/fake-signal.ts";
import { startFakeWhatsApp } from "../harness/fake-whatsapp.ts";
import { startSyncServer, type SyncServer } from "../harness/sync-server.ts";

const PASSPHRASE = "correct horse battery staple";
export type Signal = Awaited<ReturnType<typeof startFakeSignal>>;
export type WhatsApp = Awaited<ReturnType<typeof startFakeWhatsApp>>;
export type Bridge = Awaited<ReturnType<typeof startChatBridge>>;

/** A sync server, and a phone with both services for a bridge to be linked to. */
export const it = test.extend<{ server: SyncServer; signal: Signal; whatsapp: WhatsApp; addBridge: (page: Page) => Promise<Bridge> }>({
  server: async ({ fake }, use) => {
    const server = await startSyncServer({ authorityUrl: fake.authorityUrl });
    await use(server);
    await server.close();
  },
  // eslint-disable-next-line no-empty-pattern
  signal: async ({}, use) => {
    const signal = await startFakeSignal();
    await use(signal);
    await signal.close();
  },
  // eslint-disable-next-line no-empty-pattern
  whatsapp: async ({}, use) => {
    const whatsapp = await startFakeWhatsApp();
    await use(whatsapp);
    await whatsapp.close();
  },
  /** Adds a bridge in Settings, and starts it with the code from there. */
  addBridge: async ({ server, signal, whatsapp }, use) => {
    const all: Bridge[] = [];
    await use(async (page) => {
      await openSettings(page, "bridge");
      await page.getByTestId("bridge-add").click();
      const code = (await page.getByTestId("bridge-code").textContent())!.trim();
      const bridge = await startChatBridge({ server, signal, whatsapp, code });
      all.push(bridge);
      await expect(page.getByTestId("bridge-section")).toHaveAttribute("data-state", "on", { timeout: 20_000 });
      await expect(page.getByTestId("bridge-code")).toHaveCount(0);
      return bridge;
    });
    for (const b of all) await b.close();
  },
});

export async function turnOnSync(page: Page, server: SyncServer) {
  await openSettings(page, "sync");
  await page.getByTestId("sync-server").fill(server.url);
  await page.getByTestId("sync-connect").click();
  if (await page.getByTestId("sync-secret").or(page.getByTestId("sync-passphrase")).first().getAttribute("data-testid") === "sync-secret") {
    await page.getByTestId("sync-secret").fill(PASSPHRASE);
    await page.getByTestId("sync-join").click();
  } else {
    await page.getByTestId("sync-passphrase").fill(PASSPHRASE);
    await page.getByTestId("sync-passphrase-confirm").fill(PASSPHRASE);
    await page.getByTestId("sync-create").click();
    await page.getByTestId("sync-recovery-done").click();
  }
  await expect(page.getByTestId("sync-section")).toHaveAttribute("data-state", "idle", { timeout: 15_000 });
  await page.keyboard.press("Escape");
}

export async function secondPc(fake: Parameters<typeof launchApp>[0]["fake"] & { clientId: string }, server: SyncServer): Promise<LaunchedApp> {
  const b = await launchApp({ fake });
  await signIn(b.page, fake.clientId);
  await waitForSyncIdle(b.page);
  await turnOnSync(b.page, server);
  return b;
}

export const live = (w: Page) => expect(w.getByTestId("chat-refresh")).toHaveAttribute("data-live", "live", { timeout: 20_000 });
export const input = (w: Page) => w.getByTestId("chat-input");

/** How many records the server has from a PC or the bridge. */
export const records = (server: SyncServer, writer: "pc" | "bridge") => {
  const db = new DatabaseSync(server.databasePath, { readOnly: true });
  try {
    return (db.prepare("SELECT count(*) AS n FROM records r JOIN logs l ON l.n = r.log WHERE l.writer = ?").get(writer) as { n: number }).n;
  } finally {
    db.close();
  }
};

/** The server's records, by whether a proof has taken their place. */
export const removed = (server: SyncServer) => {
  const db = new DatabaseSync(server.databasePath, { readOnly: true });
  try {
    return (db.prepare("SELECT count(*) AS n FROM records WHERE removed").get() as { n: number }).n;
  } finally {
    db.close();
  }
};
