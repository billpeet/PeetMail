// The chat bridge (docs/CHAT-BRIDGE.md): two PCs and one linked device, through the real sync
// server and the real bridge, with a stand-in for the program that talks to Signal.
import { DatabaseSync } from "node:sqlite";
import type { Page } from "@playwright/test";
import { expect, openSettings, snap, test, waitForSyncIdle } from "./fixtures";
import { bubble, chatRow, open, openWindow } from "./chatWindow";
import { launchApp, signIn, waitForKeyboard, type LaunchedApp } from "../harness/app.ts";
import { startChatBridge } from "../harness/chat-bridge.ts";
import { FAMILY, ME, messageId, ROSA, startFakeSignal, TOM } from "../harness/fake-signal.ts";
import { startSyncServer, type SyncServer } from "../harness/sync-server.ts";

const PASSPHRASE = "correct horse battery staple";
type Signal = Awaited<ReturnType<typeof startFakeSignal>>;
type Bridge = Awaited<ReturnType<typeof startChatBridge>>;

const it = test.extend<{ server: SyncServer; signal: Signal; addBridge: (page: Page) => Promise<Bridge> }>({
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
  /** Adds a bridge in Settings, and starts it with the code from there. */
  addBridge: async ({ server, signal }, use) => {
    const all: Bridge[] = [];
    await use(async (page) => {
      await openSettings(page, "bridge");
      await page.getByTestId("bridge-add").click();
      const code = (await page.getByTestId("bridge-code").textContent())!.trim();
      const bridge = await startChatBridge({ server, signal, code });
      all.push(bridge);
      await expect(page.getByTestId("bridge-section")).toHaveAttribute("data-state", "on", { timeout: 20_000 });
      await expect(page.getByTestId("bridge-code")).toHaveCount(0);
      return bridge;
    });
    for (const b of all) await b.close();
  },
});

async function turnOnSync(page: Page, server: SyncServer) {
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

async function secondPc(fake: Parameters<typeof launchApp>[0]["fake"] & { clientId: string }, server: SyncServer): Promise<LaunchedApp> {
  const b = await launchApp({ fake });
  await signIn(b.page, fake.clientId);
  await waitForSyncIdle(b.page);
  await turnOnSync(b.page, server);
  return b;
}

/** Links the phone in the chat window. */
async function link(w: Page, signal: Signal) {
  await w.getByTestId("chat-connect-signal").click();
  await expect(w.getByTestId("chat-link-shared")).toBeVisible();
  await w.getByTestId("chat-link-start").click();
  await signal.asked("link");
  signal.code();
  await expect(w.getByTestId("chat-link-code")).toBeVisible();
  await signal.link();
  await expect(w.getByTestId("chat-link")).toHaveCount(0, { timeout: 15_000 });
  await expect(chatRow(w, ROSA)).toContainText("See you at noon", { timeout: 15_000 });
}

const live = (w: Page) => expect(w.getByTestId("chat-refresh")).toHaveAttribute("data-live", "live", { timeout: 20_000 });
const input = (w: Page) => w.getByTestId("chat-input");

/** The server's records, by whether a proof has taken their place. */
const removed = (server: SyncServer) => {
  const db = new DatabaseSync(server.databasePath, { readOnly: true });
  try {
    return (db.prepare("SELECT count(*) AS n FROM records WHERE removed").get() as { n: number }).n;
  } finally {
    db.close();
  }
};

it("two PCs share one linked device: history, pictures, and what each does", async ({ inbox: a, app, fake, server, signal, addBridge }, testInfo) => {
  test.setTimeout(180_000);
  await turnOnSync(a, server);
  await openSettings(a, "bridge");
  await expect(a.getByTestId("bridge-add")).toBeVisible({ timeout: 15_000 });
  await snap(a, testInfo, "bridge-none");
  await a.keyboard.press("Escape");
  const bridge = await addBridge(a);
  const keys = await a.getByTestId("bridge-fingerprint").textContent();
  await snap(a, testInfo, "bridge-on");
  await a.keyboard.press("Escape");
  const onA = await openWindow(app);
  await link(onA, signal);
  await live(onA);
  await open(onA, ROSA);
  await expect(bubble(onA, "And the view").locator("img").nth(1)).toHaveAttribute("src", /^data:image\/png/);
  // Both of Rosa's pictures are on the server by now, or soon.
  await expect.poll(() => signal.of("download").length, { timeout: 20_000 }).toBeGreaterThanOrEqual(2);
  await expect.poll(() => server.databaseBytes().length, { timeout: 20_000 }).toBeGreaterThan(0);
  await onA.waitForTimeout(2500);

  // Signal has none of the files any more when the other PC comes.
  signal.fail = (c) => (c.op === "download" ? "gone" : null);
  const second = await secondPc(fake, server);
  try {
    const onB = await openWindow(second as unknown as typeof app);
    await expect(chatRow(onB, ROSA)).toContainText("Rosa Diaz", { timeout: 20_000 });
    await expect(chatRow(onB, FAMILY)).toContainText("Family");
    await live(onB);
    await open(onB, ROSA);
    await expect(bubble(onB, "Are you coming on Sunday?").locator("strong")).toHaveText("coming");
    await expect(bubble(onB, "And the view").locator("img").nth(1)).toHaveAttribute("src", /^data:image\/png/);
    await snap(onB, testInfo, "bridge-second-pc");
    await openSettings(second.page, "bridge");
    await expect(second.page.getByTestId("bridge-fingerprint")).toHaveText(keys!);
    await second.page.keyboard.press("Escape");
    signal.fail = null;

    // Somebody writes: once on each.
    const at = await signal.receive(ROSA, ROSA, "Bring a hat");
    for (const w of [onA, onB]) await expect(bubble(w, "Bring a hat")).toHaveCount(1);
    // What's done on one PC shows on the other.
    await input(onA).fill("I have two");
    await onA.keyboard.press("Enter");
    await expect(bubble(onA, "I have two")).toHaveAttribute("data-state", "sent");
    await expect(bubble(onB, "I have two")).toHaveCount(1);
    await expect(bubble(onA, "I have two")).toHaveCount(1);
    await bubble(onB, "Bring a hat").hover();
    await bubble(onB, "Bring a hat").getByTestId("chat-react").click();
    await onB.getByTestId("chat-reaction-choice").nth(0).click();
    await expect(bubble(onA, "Bring a hat").getByTestId("chat-reaction")).toHaveText("👍 1");
    await bubble(onB, "I have two").hover();
    await bubble(onB, "I have two").getByTestId("chat-edit").click();
    await input(onB).fill("I have three");
    await onB.keyboard.press("Enter");
    await expect(bubble(onA, "I have three").getByTestId("chat-edited")).toBeVisible();
    expect(signal.of("react")).toMatchObject([{ emoji: "👍", target: { from: ROSA, at } }]);

    // Read on one, read on the other.
    await open(onA, FAMILY);
    await open(onB, FAMILY);
    const unread = await signal.receive(ROSA, ROSA, "Hello?");
    for (const w of [onA, onB]) await expect(chatRow(w, ROSA)).toHaveAttribute("data-unread", "true");
    await open(onA, ROSA);
    await expect(chatRow(onB, ROSA)).toHaveAttribute("data-unread", "false");
    expect(signal.of("read").filter((c) => c.at.includes(unread))).toHaveLength(1);

    // A picture goes by way of the server, and is there for both.
    await onB.evaluate((data) => {
      const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
      const t = new DataTransfer();
      t.items.add(new File([bytes], "x.png", { type: "image/png" }));
      document.querySelector("[data-testid=chat-input]")!.dispatchEvent(new ClipboardEvent("paste", { clipboardData: t, bubbles: true, cancelable: true }));
    }, "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==");
    await input(onB).fill("My garden");
    await onB.keyboard.press("Enter");
    await expect(bubble(onB, "My garden")).toHaveAttribute("data-state", "sent");
    expect(signal.of("send").at(-1)!.images).toMatchObject([{ type: "image/jpeg", data: expect.stringMatching(/^\/9j\//) }]);
    await open(onA, FAMILY);
    await expect(bubble(onA, "My garden").locator("img")).toHaveAttribute("src", /^data:image/);

    // Deleted for everyone, it's gone from the server as well, with all that was done to it.
    expect(removed(server)).toBe(0);
    await open(onA, ROSA);
    await bubble(onA, "I have three").hover();
    await bubble(onA, "I have three").getByTestId("chat-delete").click();
    await onA.keyboard.press("Enter");
    await open(onB, ROSA);
    await expect(onB.locator(`[data-message-id="${messageId(ME, signal.of("send")[0].at)}"]`)).toContainText("deleted");
    // The message and its edit.
    await expect.poll(() => removed(server), { timeout: 20_000 }).toBe(2);
    await signal.receive(ROSA, ROSA, "Still there?");
    for (const w of [onA, onB]) await expect(bubble(w, "Still there?")).toHaveCount(1);

    // Nobody can read along.
    for (const [what, text] of [["the server", server.databaseBytes().toString("latin1") + server.log()], ["the bridge", bridge.bytes().toString("latin1") + bridge.log()]]) {
      for (const secret of ["Bring a hat", "See you at noon", "Rosa Diaz", "+61400000001", ROSA.split("@")[0], ME.split("@")[0]]) {
        expect(text, `${secret} at ${what}`).not.toContain(secret);
      }
    }
  } finally {
    await second.close();
  }
});

it("a bridge that stops is waited for, unlocked when it's back, and nothing's lost", async ({ inbox: a, app, server, signal, addBridge }) => {
  await turnOnSync(a, server);
  const bridge = await addBridge(a);
  await a.keyboard.press("Escape");
  const w = await openWindow(app);
  await link(w, signal);
  await live(w);
  await bridge.stop();
  await expect(w.getByTestId("chat-live-problem")).toContainText("isn't connected", { timeout: 15_000 });
  await open(w, ROSA);
  await input(w).fill("Anybody?");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "Anybody?")).toHaveAttribute("data-state", "failed");

  bridge.start();
  await live(w);
  await expect(w.getByTestId("chat-live-problem")).toHaveCount(0);
  await bubble(w, "Anybody?").getByTestId("chat-retry").click();
  await expect(bubble(w, "Anybody?")).toHaveAttribute("data-state", "sent");
  expect(signal.of("send")).toHaveLength(1);
  await signal.receive(ROSA, ROSA, "Me");
  await expect(bubble(w, "Me").last()).toBeVisible();
  // And so is one on its way while the sync server restarts.
  await server.restart();
  await live(w);
  await signal.receive(ROSA, ROSA, "And me again");
  await expect(bubble(w, "And me again")).toHaveCount(1, { timeout: 20_000 });
});

it("it's unlinked for all, and paired again the chats carry on", async ({ inbox: a, app, server, signal, addBridge }) => {
  await turnOnSync(a, server);
  const bridge = await addBridge(a);
  await a.keyboard.press("Escape");
  const w = await openWindow(app);
  await link(w, signal);
  await live(w);
  await w.getByTestId("chat-unlink").click();
  await expect(w.getByTestId("chat-ask-unlink")).toContainText("none of your PCs");
  await w.getByTestId("chat-ask-unlink-yes").click();
  await expect(w.getByTestId("chat-live-problem")).toContainText("isn't linked", { timeout: 15_000 });
  expect(signal.of("unlink")).toHaveLength(1);
  await expect(chatRow(w, ROSA)).toContainText("See you at noon");

  // It has lost its storage, so to speak: another code starts it over.
  await openSettings(a, "bridge");
  await a.getByTestId("bridge-pair").click();
  await a.getByTestId("bridge-pair-confirm").click();
  const code = (await a.getByTestId("bridge-code").textContent())!.trim();
  await bridge.stop();
  bridge.start(code);
  await expect(a.getByTestId("bridge-code")).toHaveCount(0, { timeout: 20_000 });
  await expect(a.getByTestId("bridge-section")).toHaveAttribute("data-state", "on");
  await a.keyboard.press("Escape");
  await w.getByTestId("chat-reconnect").click();
  await w.getByTestId("chat-link-start").click();
  await signal.asked("link");
  signal.code();
  await signal.link();
  await live(w);
  await expect(w.locator("[data-testid=chat-account][data-account-id^=signal]")).toHaveCount(1);
  const at = await signal.receive(FAMILY, TOM, "Back again");
  await open(w, FAMILY);
  await expect(w.locator(`[data-message-id="${messageId(TOM, at)}"]`)).toHaveCount(1);
  await expect(bubble(w, "Who has the keys?").first()).toBeVisible();

  // Removed, the phone is let go of first, and the messages stay.
  await openSettings(a, "bridge");
  await a.getByTestId("bridge-remove").click();
  await a.getByTestId("bridge-remove-confirm").click();
  await expect(a.getByTestId("bridge-add")).toBeVisible({ timeout: 20_000 });
  expect(signal.of("unlink")).toHaveLength(2);
  await expect(w.getByTestId("chat-live-problem")).toContainText("was removed");
  await expect(chatRow(w, FAMILY)).toContainText("Back again");
});

it("after losing a PC the keys are replaced, and everything carries on", async ({ inbox: a, app, fake, server, signal, addBridge }, testInfo) => {
  test.setTimeout(180_000);
  await turnOnSync(a, server);
  const bridge = await addBridge(a);
  const keys = () => a.getByTestId("bridge-fingerprint").textContent();
  const first = await keys();
  await a.keyboard.press("Escape");
  const onA = await openWindow(app);
  await link(onA, signal);
  await live(onA);
  const second = await secondPc(fake, server);
  let third: LaunchedApp | undefined;
  try {
    const onB = await openWindow(second as unknown as typeof app);
    await expect(chatRow(onB, ROSA)).toContainText("See you at noon", { timeout: 20_000 });
    await live(onB);

    // With the bridge there it takes a moment, and the other PC goes along.
    await openSettings(a, "bridge");
    await a.getByTestId("bridge-replace").click();
    await snap(a, testInfo, "bridge-replace");
    await a.getByTestId("bridge-replace-confirm").click();
    await expect(a.getByTestId("bridge-fingerprint")).not.toHaveText(first!, { timeout: 20_000 });
    await expect(a.getByTestId("bridge-replacing")).toHaveCount(0);
    const next = await keys();
    await openSettings(second.page, "bridge");
    await expect(second.page.getByTestId("bridge-fingerprint")).toHaveText(next!, { timeout: 20_000 });
    await second.page.keyboard.press("Escape");
    await signal.receive(ROSA, ROSA, "With other keys");
    for (const w of [onA, onB]) await expect(chatRow(w, ROSA)).toContainText("With other keys");
    await open(onB, ROSA);
    await input(onB).fill("Here too");
    await onB.keyboard.press("Enter");
    await expect(bubble(onB, "Here too")).toHaveAttribute("data-state", "sent");
    await expect(chatRow(onA, ROSA)).toContainText("Here too");

    // Lost while the bridge is off: it hears of it when it's back.
    await bridge.stop();
    await openSettings(a, "sync");
    await a.locator("[data-testid=sync-device][data-current=false]").getByTestId("sync-device-revoke").click();
    await expect(a.getByTestId("sync-knew-keys")).toContainText("lost or stolen");
    await snap(a, testInfo, "bridge-lost-pc");
    await a.getByTestId("sync-to-bridge").click();
    await expect(a.getByTestId("bridge-section")).toHaveAttribute("data-state", "away", { timeout: 20_000 });
    await a.getByTestId("bridge-replace").click();
    await a.getByTestId("bridge-replace-confirm").click();
    await expect(a.getByTestId("bridge-replacing")).toBeVisible();
    await expect(a.getByTestId("bridge-fingerprint")).toHaveText(next!);
    bridge.start();
    await expect(a.getByTestId("bridge-replacing")).toHaveCount(0, { timeout: 30_000 });
    await expect(a.getByTestId("bridge-fingerprint")).not.toHaveText(next!);
    await expect(a.getByTestId("bridge-section")).toHaveAttribute("data-state", "on");
    const last = await keys();
    await a.keyboard.press("Escape");
    await live(onA);
    await signal.receive(ROSA, ROSA, "Not for the lost one");
    await expect(chatRow(onA, ROSA)).toContainText("Not for the lost one");
    await expect(chatRow(onB, ROSA)).not.toContainText("Not for the lost one");
    expect(signal.of("link"), "the phone stays linked").toHaveLength(1);

    // A new PC reads what was written with each of them.
    third = await secondPc(fake, server);
    const onC = await openWindow(third as unknown as typeof app);
    await expect(chatRow(onC, ROSA)).toContainText("Not for the lost one", { timeout: 20_000 });
    await open(onC, ROSA);
    for (const text of ["See you at noon", "With other keys", "Here too"]) await expect(bubble(onC, text)).toHaveCount(1);
    await openSettings(third.page, "bridge");
    await expect(third.page.getByTestId("bridge-fingerprint")).toHaveText(last!);
  } finally {
    await second.close();
    await third?.close();
  }
});

it("any PC gives the bridge the new keys", async ({ inbox: a, app, fake, server, signal, addBridge }) => {
  test.setTimeout(120_000);
  await turnOnSync(a, server);
  const bridge = await addBridge(a);
  const first = await a.getByTestId("bridge-fingerprint").textContent();
  await a.keyboard.press("Escape");
  await link(await openWindow(app), signal);
  const second = await secondPc(fake, server);
  try {
    const onB = await openWindow(second as unknown as typeof app);
    await live(onB);
    await openSettings(second.page, "bridge");
    await expect(second.page.getByTestId("bridge-fingerprint")).toHaveText(first!);
    await bridge.stop();
    await openSettings(a, "bridge");
    await a.getByTestId("bridge-replace").click();
    await a.getByTestId("bridge-replace-confirm").click();
    await expect(a.getByTestId("bridge-replacing")).toBeVisible();
    await expect(second.page.getByTestId("bridge-replacing")).toBeVisible();
    // The one that made them is off when the bridge is back.
    await app.kill();
    bridge.start();
    await expect(second.page.getByTestId("bridge-replacing")).toHaveCount(0, { timeout: 30_000 });
    await expect(second.page.getByTestId("bridge-fingerprint")).not.toHaveText(first!);
    await signal.receive(ROSA, ROSA, "With the new ones");
    await expect(chatRow(onB, ROSA)).toContainText("With the new ones");
  } finally {
    await second.close();
  }
});

it("a code outlives PeetMail, and what the old bridge got before the new one came is still read", async ({ inbox: a, app, fake, server, signal, addBridge }) => {
  await turnOnSync(a, server);
  const bridge = await addBridge(a);
  await a.keyboard.press("Escape");
  const w = await openWindow(app);
  await link(w, signal);
  await live(w);
  await openSettings(a, "bridge");
  await a.getByTestId("bridge-pair").click();
  await a.getByTestId("bridge-pair-confirm").click();
  const code = (await a.getByTestId("bridge-code").textContent())!.trim();
  await app.kill();
  // Nobody has this but the bridge that's about to be replaced, and Signal won't send it again.
  await signal.receive(ROSA, ROSA, "While you were out");
  await bridge.stop();
  bridge.start(code);

  const again = await launchApp({ fake, dataDir: app.dataDir });
  try {
    await expect(again.page.getByTestId("inbox")).toBeVisible({ timeout: 15_000 });
    await waitForKeyboard(again.page);
    await openSettings(again.page, "bridge");
    await expect(again.page.getByTestId("bridge-section")).toHaveAttribute("data-state", "on", { timeout: 20_000 });
    await expect(again.page.getByTestId("bridge-code")).toHaveCount(0);
    await again.page.keyboard.press("Escape");
    const w = await openWindow(again as unknown as typeof app);
    await expect(chatRow(w, ROSA)).toContainText("While you were out", { timeout: 20_000 });
  } finally {
    await again.close();
  }
});

it("linked without the history, it's live at once", async ({ inbox: a, app, server, signal, addBridge }) => {
  await turnOnSync(a, server);
  await addBridge(a);
  await a.keyboard.press("Escape");
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-signal").click();
  await w.getByTestId("chat-link-start").click();
  await signal.asked("link");
  signal.code();
  await expect(w.getByTestId("chat-link-code")).toBeVisible();
  await signal.scan();
  signal.say({ type: "history", state: "none" });
  await expect(w.getByTestId("chat-link")).toHaveCount(0, { timeout: 15_000 });
  await live(w);
  await signal.receive(ROSA, ROSA, "First one");
  await expect(chatRow(w, ROSA)).toContainText("First one");
});

it.describe("a PC that's linked itself", () => {
  // Its own line to the phone, apart from the bridge's.
  const own = it.extend<{ direct: Signal }>({
    direct: async ({ signal }, use) => {
      const direct = await startFakeSignal(signal);
      await use(direct);
      await direct.close();
    },
    appEnv: async ({ direct }, use) => use({ PEETMAIL_SIGNAL_ADDR: direct.addr }),
  });

  async function linkItself(w: Page, direct: Signal) {
    await w.getByTestId("chat-connect-signal").click();
    await w.getByTestId("chat-link-start").click();
    await direct.asked("link");
    direct.code();
    await direct.link();
    await expect(chatRow(w, ROSA)).toContainText("See you at noon", { timeout: 15_000 });
    await direct.receive(ROSA, ROSA, "Only this PC has this");
  }

  own("changes over in one step, once nothing is waiting for it", async ({ inbox: a, app, fake, server, signal, direct, addBridge }, testInfo) => {
    own.setTimeout(150_000);
    await turnOnSync(a, server);
    const w = await openWindow(app);
    await linkItself(w, direct);
    await expect(w.getByTestId("chat-use-bridge"), "there's none yet").toHaveCount(0);
    await addBridge(a);
    await a.keyboard.press("Escape");
    await expect(w.getByTestId("chat-use-bridge")).toBeVisible();
    await snap(w, testInfo, "bridge-use");

    const second = await secondPc(fake, server);
    try {
      const onB = await openWindow(second as unknown as typeof app);
      await link(onB, signal);
      await signal.receive(ROSA, ROSA, "For the bridge");
      await expect(chatRow(onB, ROSA)).toContainText("For the bridge");

      const use = async () => {
        await w.getByTestId("chat-use-bridge").click();
        await w.getByTestId("chat-ask-bridge-yes").click();
      };
      // Messages are still waiting for this PC that nobody else gets.
      direct.behind = true;
      direct.say({ type: "disconnected" });
      await use();
      await expect(w.getByTestId("chat-toast")).toContainText("isn't connected to Signal");
      direct.say({ type: "connected" });
      await live(w);
      await use();
      await expect(w.getByTestId("chat-toast")).toContainText("still getting new messages");
      direct.behind = false;
      direct.say({ type: "history", state: "fetching" });
      await use();
      await expect(w.getByTestId("chat-toast")).toContainText("older messages from your phone");
      direct.say({ type: "history", state: "done" });
      direct.fail = (c) => (c.op === "unlink" ? "other" : null);
      await use();
      await expect(w.getByTestId("chat-toast")).toContainText("still linked itself");
      direct.fail = null;
      expect(direct.of("unlink")).toHaveLength(0);
      await expect(w.getByTestId("chat-account-bridged")).toHaveCount(0);
      await direct.receive(ROSA, ROSA, "One more for this PC");
      await expect(chatRow(w, ROSA)).toContainText("One more for this PC");

      await w.getByTestId("chat-use-bridge").click();
      await snap(w, testInfo, "bridge-use-ask");
      await w.getByTestId("chat-ask-bridge-yes").click();
      await expect(w.getByTestId("chat-account-bridged")).toHaveText("via chat bridge", { timeout: 20_000 });
      await live(w);
      await expect(w.getByTestId("chat-use-bridge")).toHaveCount(0);
      await expect(w.getByTestId("chat-live-problem")).toHaveCount(0);
      await open(w, ROSA);
      for (const text of ["See you at noon", "Only this PC has this", "For the bridge", "One more for this PC"]) await expect(bubble(w, text)).toHaveCount(1, { timeout: 20_000 });
      expect(direct.of("unlink")).toHaveLength(1);
      expect(signal.of("unlink")).toHaveLength(0);
      await signal.receive(ROSA, ROSA, "To both");
      for (const x of [w, onB]) await expect(chatRow(x, ROSA)).toContainText("To both");
    } finally {
      await second.close();
    }
  });

  own("goes on through the bridge when the phone lets go of it", async ({ inbox: a, app, fake, server, signal, direct, addBridge }) => {
    await turnOnSync(a, server);
    const w = await openWindow(app);
    await linkItself(w, direct);
    await addBridge(a);
    await a.keyboard.press("Escape");
    const second = await secondPc(fake, server);
    try {
      const onB = await openWindow(second as unknown as typeof app);
      await link(onB, signal);
      await signal.receive(ROSA, ROSA, "For the bridge");
      await expect(chatRow(onB, ROSA)).toContainText("For the bridge");
      // As when PeetMail was stopped just after it had asked for that. Nothing else happens.
      direct.say({ type: "loggedOut" });
      await expect(w.getByTestId("chat-account-bridged")).toHaveText("via chat bridge");
      await expect(chatRow(w, ROSA)).toContainText("For the bridge");
      await live(w);
      await expect(w.getByTestId("chat-live-problem")).toHaveCount(0);
    } finally {
      await second.close();
    }
  });

  own("stays as it is when it can't let go yet, and the phone isn't linked to the bridge twice", async ({ inbox: a, app, server, signal, direct, addBridge }) => {
    await turnOnSync(a, server);
    const w = await openWindow(app);
    await linkItself(w, direct);
    await addBridge(a);
    await a.keyboard.press("Escape");
    await w.getByTestId("chat-use-bridge").click();
    await w.getByTestId("chat-ask-bridge-yes").click();
    await w.getByTestId("chat-link-start").click();
    await signal.asked("link");
    signal.code();
    await expect(w.getByTestId("chat-link-code")).toBeVisible();
    direct.say({ type: "disconnected" });
    await signal.link();
    await expect(w.getByTestId("chat-link"), "there's nothing more to scan").toHaveCount(0, { timeout: 20_000 });
    await expect(w.getByTestId("chat-toast")).toContainText("doesn't use your chat bridge yet");
    expect(direct.of("unlink")).toHaveLength(0);
    direct.behind = true;
    direct.say({ type: "connected" });
    direct.behind = false;
    await live(w);
    await w.getByTestId("chat-use-bridge").click();
    await w.getByTestId("chat-ask-bridge-yes").click();
    await expect(w.getByTestId("chat-account-bridged")).toHaveText("via chat bridge", { timeout: 20_000 });
    expect(signal.of("link")).toHaveLength(1);
  });

  own("links the bridge first if that doesn't have the phone", async ({ inbox: a, app, server, signal, direct, addBridge }) => {
    await turnOnSync(a, server);
    const w = await openWindow(app);
    await linkItself(w, direct);
    await addBridge(a);
    await a.keyboard.press("Escape");
    await w.getByTestId("chat-use-bridge").click();
    await w.getByTestId("chat-ask-bridge-yes").click();
    await expect(w.getByTestId("chat-link-shared")).toBeVisible();
    await w.getByTestId("chat-link-start").click();
    await signal.asked("link");
    signal.code();
    await expect(w.getByTestId("chat-link-code")).toBeVisible();
    expect(direct.of("unlink")).toHaveLength(0);
    await signal.link();
    await expect(w.getByTestId("chat-link")).toHaveCount(0, { timeout: 20_000 });
    await expect(w.getByTestId("chat-account-bridged")).toHaveText("via chat bridge");
    await expect(w.locator("[data-testid=chat-account][data-account-id^=signal]")).toHaveCount(1);
    await live(w);
    expect(direct.of("unlink")).toHaveLength(1);
    await open(w, ROSA);
    for (const text of ["See you at noon", "Only this PC has this"]) await expect(bubble(w, text)).toHaveCount(1);
    await signal.receive(ROSA, ROSA, "From the bridge");
    await expect(bubble(w, "From the bridge")).toHaveCount(1);
  });

  own("goes on through the bridge once it's unlinked, with what it had", async ({ inbox: a, app, fake, server, signal, direct, addBridge }) => {
    own.setTimeout(150_000);
    await turnOnSync(a, server);
    const w = await openWindow(app);
    await linkItself(w, direct);
    await addBridge(a);
    await a.keyboard.press("Escape");

    // The other PC links the same phone to the bridge.
    const second = await secondPc(fake, server);
    try {
      const onB = await openWindow(second as unknown as typeof app);
      await link(onB, signal);
      await signal.receive(ROSA, ROSA, "For the bridge");
      await expect(chatRow(onB, ROSA)).toContainText("For the bridge");
      await expect(chatRow(w, ROSA), "that's not for this PC yet").toContainText("Only this PC has this");
      await expect(onB.getByTestId("chat-account-bridged")).toHaveText("via chat bridge");
      await expect(w.getByTestId("chat-account-bridged")).toHaveCount(0);

      await w.getByTestId("chat-unlink").click();
      await expect(w.getByTestId("chat-ask-unlink")).not.toContainText("none of your PCs");
      await w.getByTestId("chat-ask-unlink-yes").click();
      await expect(chatRow(w, ROSA)).toContainText("For the bridge", { timeout: 20_000 });
      await live(w);
      await expect(w.getByTestId("chat-account-bridged")).toHaveText("via chat bridge");
      await expect(w.getByTestId("chat-live-problem")).toHaveCount(0);
      await open(w, ROSA);
      await expect(bubble(w, "Only this PC has this")).toHaveCount(1);
      await expect(bubble(w, "See you at noon")).toHaveCount(1);
      expect(direct.of("unlink")).toHaveLength(1);
      expect(signal.of("unlink")).toHaveLength(0);
      await input(w).fill("Through the bridge");
      await w.keyboard.press("Enter");
      await expect(bubble(w, "Through the bridge")).toHaveAttribute("data-state", "sent");
      expect(signal.of("send")).toHaveLength(1);
    } finally {
      await second.close();
    }
  });
});

it("without a sync server for it, Settings says what's missing", async ({ inbox: a }) => {
  await openSettings(a, "bridge");
  await expect(a.getByTestId("bridge-off")).toContainText("needs settings sync");
  await a.getByTestId("bridge-to-sync").click();
  await expect(a.getByTestId("sync-server")).toBeVisible();
});
