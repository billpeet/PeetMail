// WhatsApp through the chat bridge (docs/CHAT-BRIDGE.md): through the real sync server, the real
// bridge and its program for WhatsApp, with a stand-in for WhatsApp itself.
import type { Page } from "@playwright/test";
import { expect, openSettings, snap } from "./fixtures";
import { it, input, live, records, removed, secondPc, turnOnSync, type WhatsApp } from "./chatBridge";
import { bubble, chatRow, open, openWindow, type App } from "./chatWindow";
import { FAMILY, ME, ROSA, startFakeWhatsApp, TOM } from "../harness/fake-whatsapp.ts";

/** The phone scans the code that's asked for, and sends what it has. */
async function scan(w: Page, phone: WhatsApp) {
  const before = phone.session();
  await w.getByTestId("chat-link-start").click();
  await phone.linking(before);
  await phone.happen({ type: "code", code: "2@one,two,three" });
  await expect(w.getByTestId("chat-link-code")).toBeVisible();
  await phone.link();
  await expect(w.getByTestId("chat-link")).toHaveCount(0, { timeout: 15_000 });
}

async function link(w: Page, phone: WhatsApp) {
  await w.getByTestId("chat-connect-whatsapp").click();
  await expect(w.getByTestId("chat-link-shared")).toBeVisible();
  await scan(w, phone);
  await expect(chatRow(w, ROSA)).toContainText("See you at noon", { timeout: 15_000 });
}

const send = async (w: Page, text: string) => {
  await input(w).fill(text);
  await w.keyboard.press("Enter");
};

it("two PCs share one linked device on WhatsApp too", async ({ inbox: a, app, fake, server, whatsapp: phone, addBridge }, testInfo) => {
  it.setTimeout(180_000);
  await turnOnSync(a, server);
  const bridge = await addBridge(a);
  await a.keyboard.press("Escape");
  const onA = await openWindow(app);
  await link(onA, phone);
  await live(onA);
  await expect(onA.getByTestId("chat-account-bridged")).toHaveText("via chat bridge");
  await snap(onA, testInfo, "bridge-whatsapp");
  // Names come with the history, and after it.
  await expect(chatRow(onA, ROSA)).toContainText("Rosa Diaz");
  await open(onA, FAMILY);
  await expect(bubble(onA, "Who has the keys?").first()).toContainText("Tommy");
  // Her picture is on the server by now, or soon. Later WhatsApp has none of the files any more.
  await expect.poll(() => phone.of("download").length, { timeout: 20_000 }).toBeGreaterThanOrEqual(1);
  await onA.waitForTimeout(1500);
  phone.fail = /download/;

  const second = await secondPc(fake, server);
  try {
    const onB = await openWindow(second as unknown as App);
    await expect(chatRow(onB, ROSA)).toContainText("Rosa Diaz", { timeout: 20_000 });
    await expect(chatRow(onB, FAMILY)).toContainText("Family");
    await live(onB);
    await open(onB, ROSA);
    await expect(bubble(onB, "Are you coming on Sunday?").locator("strong")).toHaveText("coming");
    await expect(bubble(onB, "And the view").locator("img")).toHaveAttribute("src", /^data:image\/png/);
    phone.fail = null;

    // Somebody writes: once on each. And what's done on one PC shows on the other.
    await phone.receive(ROSA, "Bring a hat");
    for (const w of [onA, onB]) await expect(chatRow(w, ROSA)).toContainText("Bring a hat");
    await open(onA, ROSA);
    await send(onA, "I have two");
    await expect(bubble(onA, "I have two")).toHaveAttribute("data-state", "sent");
    for (const w of [onA, onB]) await expect(bubble(w, "I have two")).toHaveCount(1);
    expect(phone.of("send")).toMatchObject([{ chat: ROSA, text: "I have two" }]);
    await bubble(onB, "Bring a hat").hover();
    await bubble(onB, "Bring a hat").getByTestId("chat-react").click();
    await onB.getByTestId("chat-reaction-choice").nth(0).click();
    await expect(bubble(onA, "Bring a hat").getByTestId("chat-reaction")).toHaveText("👍 1");
    await bubble(onB, "I have two").hover();
    await bubble(onB, "I have two").getByTestId("chat-edit").click();
    await send(onB, "I have three");
    await expect(bubble(onA, "I have three").getByTestId("chat-edited")).toBeVisible();

    // Read on one, read on the other, and she's told once.
    await open(onA, FAMILY);
    await open(onB, FAMILY);
    const unread = await phone.receive(ROSA, "Hello?");
    for (const w of [onA, onB]) await expect(chatRow(w, ROSA)).toHaveAttribute("data-unread", "true");
    await open(onA, ROSA);
    await expect(chatRow(onB, ROSA)).toHaveAttribute("data-unread", "false");
    expect(phone.of("read").filter((c) => c.ids.includes(unread))).toHaveLength(1);

    // A picture goes by way of the server, and is there for both.
    await onB.evaluate((data) => {
      const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
      const t = new DataTransfer();
      t.items.add(new File([bytes], "x.png", { type: "image/png" }));
      document.querySelector("[data-testid=chat-input]")!.dispatchEvent(new ClipboardEvent("paste", { clipboardData: t, bubbles: true, cancelable: true }));
    }, "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==");
    await send(onB, "My garden");
    await expect(bubble(onB, "My garden")).toHaveAttribute("data-state", "sent");
    expect(phone.of("send").at(-1)).toMatchObject({ chat: FAMILY, text: "My garden", image: [1, 1, "image/jpeg"] });
    await open(onA, FAMILY);
    await expect(bubble(onA, "My garden").locator("img")).toHaveAttribute("src", /^data:image/);

    // A group nobody has heard of: each PC wants its name, and WhatsApp is asked once.
    const group = "120363000000000077@g.us";
    await phone.receive(group, "Welcome", { from: TOM });
    for (const w of [onA, onB]) await expect(chatRow(w, group)).toContainText("Group 7");
    expect(phone.of("group").filter((c) => c.id === group)).toHaveLength(1);

    // Deleted for everyone, it's gone from the server as well, with all that was done to it.
    expect(removed(server)).toBe(0);
    await open(onA, ROSA);
    await bubble(onA, "I have three").hover();
    await bubble(onA, "I have three").getByTestId("chat-delete").click();
    await onA.keyboard.press("Enter");
    await open(onB, ROSA);
    await expect(onB.locator(`[data-message-id="${phone.of("send")[0].id}"]`)).toContainText("deleted");
    // The message and its edit.
    await expect.poll(() => removed(server), { timeout: 20_000 }).toBe(2);
    await phone.receive(ROSA, "Still there?");
    for (const w of [onA, onB]) await expect(bubble(w, "Still there?")).toHaveCount(1);

    // Nobody can read along. (What the program for WhatsApp keeps isn't real here: it has a test of its own.)
    for (const [what, text] of [["the server", server.databaseBytes().toString("latin1") + server.log()], ["the bridge", bridge.bytes().toString("latin1") + bridge.log()]]) {
      for (const secret of ["Bring a hat", "See you at noon", "Rosa Diaz", ROSA.split("@")[0], ME.split("@")[0], Buffer.from("Bring a hat").toString("base64").slice(0, 14)]) {
        expect(text, `${secret} at ${what}`).not.toContain(secret);
      }
    }
  } finally {
    await second.close();
  }
});

it("WhatsApp and Signal go through one bridge, and a WhatsApp that's had enough is left alone", async ({ inbox: a, app, server, whatsapp: phone, signal, addBridge }, testInfo) => {
  it.setTimeout(120_000);
  await turnOnSync(a, server);
  const bridge = await addBridge(a);
  await a.keyboard.press("Escape");
  const w = await openWindow(app);
  await link(w, phone);
  await w.getByTestId("chat-link-signal").click();
  await w.getByTestId("chat-link-start").click();
  await signal.asked("link");
  signal.code();
  await expect(w.getByTestId("chat-link-code")).toBeVisible();
  await signal.link();
  await expect(w.getByTestId("chat-account-bridged")).toHaveCount(2, { timeout: 15_000 });
  await live(w);

  await bridge.stop();
  await expect(w.getByTestId("chat-live-problem").first()).toContainText("isn't connected", { timeout: 15_000 });
  await phone.reconnect(() => bridge.start());
  await live(w);
  await phone.receive(ROSA, "Back?");
  await expect(chatRow(w, ROSA)).toContainText("Back?");

  phone.end({ type: "banned", seconds: 7200 });
  await expect(w.getByTestId("chat-live-problem")).toContainText("restricted your number until");
  await snap(w, testInfo, "bridge-whatsapp-banned");
  await bridge.stop();
  bridge.start();
  await expect(w.getByTestId("chat-live-problem").filter({ hasText: "restricted your number until" })).toHaveCount(1, { timeout: 15_000 });
  await open(w, ROSA);
  await send(w, "Anybody?");
  await expect(bubble(w, "Anybody?")).toHaveAttribute("data-state", "failed");
  await phone.reconnect(() => w.getByTestId("chat-reconnect").click());
  await live(w);
  await expect(w.getByTestId("chat-live-problem")).toHaveCount(0);
  await bubble(w, "Anybody?").getByTestId("chat-retry").click();
  await expect(bubble(w, "Anybody?")).toHaveAttribute("data-state", "sent");
  expect(phone.of("send")).toHaveLength(1);
});

it.describe("a PC that's linked to WhatsApp itself", () => {
  // Its own line to the phone, apart from the bridge's.
  const own = it.extend<{ direct: WhatsApp }>({
    direct: async ({ whatsapp }, use) => {
      const direct = await startFakeWhatsApp(whatsapp);
      await use(direct);
      await direct.close();
    },
    appEnv: async ({ direct }, use) => use({ PEETMAIL_WHATSAPP_URL: direct.url }),
  });

  async function linkItself(w: Page, direct: WhatsApp) {
    await w.getByTestId("chat-connect-whatsapp").click();
    await scan(w, direct);
    await expect(chatRow(w, ROSA)).toContainText("See you at noon", { timeout: 15_000 });
    await direct.receive(ROSA, "Only this PC has this");
  }

  const use = async (w: Page) => {
    await w.getByTestId("chat-use-bridge").click();
    await w.getByTestId("chat-ask-bridge-yes").click();
  };

  own("changes over once nothing is waiting for it, and keeps what it has", async ({ inbox: a, app, server, whatsapp: phone, direct, addBridge }) => {
    own.setTimeout(150_000);
    await turnOnSync(a, server);
    const w = await openWindow(app);
    await linkItself(w, direct);
    await addBridge(a);
    await a.keyboard.press("Escape");
    // Messages are still waiting for this PC that nobody else gets.
    await direct.happen({ type: "disconnected" });
    await use(w);
    await expect(w.getByTestId("chat-toast")).toContainText("isn't connected to WhatsApp");
    await direct.happen({ type: "connected", behind: true });
    await live(w);
    await use(w);
    await expect(w.getByTestId("chat-toast")).toContainText("still getting new messages");
    expect(direct.of("unlink")).toHaveLength(0);
    await direct.happen({ type: "caughtUp" });

    // The bridge doesn't have that phone yet: it's linked first, and then this PC goes over.
    await use(w);
    await expect(w.getByTestId("chat-link-shared")).toBeVisible();
    // WhatsApp doesn't confirm that it let go of this PC. It goes on as it was, on a new connection.
    direct.fail = /unlink/;
    await direct.reconnect(() => scan(w, phone));
    await expect(w.getByTestId("chat-toast")).toContainText("still linked itself", { timeout: 20_000 });
    await expect(w.getByTestId("chat-account-bridged")).toHaveCount(0);
    direct.fail = null;
    await live(w);
    await direct.receive(ROSA, "And this");
    await expect(chatRow(w, ROSA)).toContainText("And this");
    await use(w);
    await expect(w.getByTestId("chat-account-bridged")).toHaveText("via chat bridge", { timeout: 20_000 });
    await live(w);
    expect(direct.of("unlink")).toHaveLength(1);
    await expect(w.locator("[data-testid=chat-account][data-account-id^=whatsapp]")).toHaveCount(1);
    await open(w, ROSA);
    for (const text of ["See you at noon", "Only this PC has this", "And this"]) await expect(bubble(w, text)).toHaveCount(1);
    await phone.receive(ROSA, "From the bridge");
    await expect(bubble(w, "From the bridge")).toHaveCount(1);
    await send(w, "Through it");
    await expect(bubble(w, "Through it")).toHaveAttribute("data-state", "sent");
    expect([direct.of("send").length, phone.of("send").length]).toEqual([0, 1]);
  });

  own("unlinked on the phone to make room, it goes on through the bridge", async ({ inbox: a, app, fake, server, whatsapp: phone, direct, addBridge }) => {
    own.setTimeout(150_000);
    await turnOnSync(a, server);
    const w = await openWindow(app);
    await linkItself(w, direct);
    const old = "61400000045@s.whatsapp.net";
    await direct.happen({ type: "messages", messages: Array.from({ length: 25 }, (_, i) => ({ chat: old, id: `P${i}`, at: Math.floor(Date.now() / 1000) - 86_400 * 200 + i, text: `Before ${i}` })) });
    await addBridge(a);
    await a.keyboard.press("Escape");
    direct.end({ type: "loggedOut" });
    await expect(w.getByTestId("chat-live-problem")).toContainText("isn't linked");
    const second = await secondPc(fake, server);
    try {
      const onB = await openWindow(second as unknown as App);
      await link(onB, phone);
      await expect(w.getByTestId("chat-account-bridged")).toHaveText("via chat bridge", { timeout: 20_000 });
      await live(w);
      await phone.receive(ROSA, "To both");
      for (const x of [w, onB]) await expect(chatRow(x, ROSA)).toContainText("To both");
      await open(w, ROSA);
      await expect(bubble(w, "Only this PC has this")).toHaveCount(1);
      // It's offered here too, until the user says no. Settings still has it then.
      await w.getByTestId("chat-add-older").click({ timeout: 20_000 });
      await w.getByTestId("chat-ask-older-never").click();
      await expect(w.getByTestId("chat-add-older")).toHaveCount(0);
      await openSettings(a, "bridge");
      await expect(a.getByTestId("bridge-older")).toHaveAttribute("data-state", "declined");
      await a.getByTestId("bridge-older-add").click();
      await expect(a.getByTestId("bridge-older")).toHaveAttribute("data-state", "done", { timeout: 30_000 });
      await onB.keyboard.press("g");
      await onB.keyboard.press("e");
      await expect(chatRow(onB, old)).toContainText("Before 24", { timeout: 20_000 });
    } finally {
      await second.close();
    }
  });

  own("adds its older messages for the other PCs, whatever happens to the server meanwhile", async ({ inbox: a, app, fake, server, whatsapp: phone, direct, addBridge }, testInfo) => {
    own.setTimeout(180_000);
    await turnOnSync(a, server);
    const w = await openWindow(app);
    await linkItself(w, direct);
    // What a phone doesn't send to a new device any more: a chat with one person, and a group.
    const old = "61400000044@s.whatsapp.net";
    const crew = "120363000000000055@g.us";
    const day = (n: number) => Math.floor(Date.now() / 1000) - n * 86_400;
    const many = Array.from({ length: 700 }, (_, i) => ({ chat: old, id: `O${i + 1}`, at: day(400) + i, fromMe: i % 2 === 1, text: `Ancient ${i + 1}` }));
    await direct.happen({ type: "messages", messages: [...many, { chat: crew, id: "C1", from: TOM, pushName: "Tommy", at: day(300), text: "The old boat", image: [640, 480] }, { chat: ROSA, id: "R0", at: day(390), text: "Long ago" }] });
    await open(w, crew);
    await expect(bubble(w, "The old boat").locator("img")).toHaveAttribute("src", /^data:image\/png/);
    await expect(chatRow(w, crew)).toContainText("Group 5");

    await addBridge(a);
    await a.keyboard.press("Escape");
    await use(w);
    await expect(w.getByTestId("chat-link-shared")).toBeVisible();
    await scan(w, phone);
    await expect(w.getByTestId("chat-account-bridged")).toHaveText("via chat bridge", { timeout: 20_000 });
    // Only what the bridge didn't get from the phone.
    await expect(w.getByTestId("chat-add-older")).toBeVisible({ timeout: 20_000 });
    await w.getByTestId("chat-add-older").click();
    await expect(w.getByTestId("chat-ask-older")).toContainText("702 messages and 1 picture");
    await snap(w, testInfo, "bridge-older-ask");
    await openSettings(a, "bridge");
    const row = a.getByTestId("bridge-older");
    await expect(row).toHaveAttribute("data-state", "offered");
    await snap(a, testInfo, "bridge-older-offered");
    const putBack = await server.backup();
    await live(w);
    await w.getByTestId("chat-ask-older-yes").click();
    await expect(row).toHaveAttribute("data-state", "adding");
    await server.restart();
    await expect(row).toHaveAttribute("data-state", "done", { timeout: 60_000 });
    await snap(a, testInfo, "bridge-older-done");
    await expect(w.getByTestId("chat-add-older")).toHaveCount(0);
    // A backup of the server from before is put back: it's all added again, without being asked.
    const pieces = () => records(server, "pc");
    expect(pieces()).toBeGreaterThan(700);
    await putBack();
    expect(pieces()).toBe(0);
    await expect.poll(pieces, { timeout: 60_000 }).toBeGreaterThan(700);
    await expect(row).toHaveAttribute("data-state", "done", { timeout: 30_000 });

    // WhatsApp has none of those files any more.
    phone.fail = /download/;
    const second = await secondPc(fake, server);
    try {
      const onB = await openWindow(second as unknown as App);
      await live(onB);
      await expect(chatRow(onB, ROSA)).toContainText("Rosa Diaz");
      await expect(chatRow(onB, ROSA)).not.toContainText("Long ago");
      // They were all seen long ago.
      await expect(chatRow(onB, old)).toHaveCount(0);
      await onB.keyboard.press("g");
      await onB.keyboard.press("e");
      await expect(chatRow(onB, old)).toContainText("Ancient 700", { timeout: 20_000 });
      await expect(chatRow(onB, old)).toHaveAttribute("data-unread", "false");
      await expect(chatRow(onB, crew)).toContainText("Group 5");
      await open(onB, crew);
      await expect(bubble(onB, "The old boat")).toContainText("Tommy");
      await expect(bubble(onB, "The old boat").locator("img")).toHaveAttribute("src", /^data:image\/png/);
      await open(onB, old);
      await expect(bubble(onB, "Ancient 700")).toHaveCount(1);
      await expect(bubble(onB, "Ancient 699")).toHaveCount(1);
      // It has them all now, so there's nothing for this one to add.
      await expect(onB.getByTestId("chat-add-older")).toHaveCount(0);

      // One that's taken back goes from the server as well.
      const before = removed(server);
      await phone.receive(old, "", { revoke: "O699" });
      await expect(bubble(onB, "Ancient 699")).toHaveCount(0);
      await expect.poll(() => removed(server), { timeout: 20_000 }).toBe(before + 1);
      const there = server.databaseBytes().toString("latin1") + server.log();
      for (const secret of ["Ancient", "The old boat", "Group 5", old.split("@")[0]]) expect(there, secret).not.toContain(secret);
    } finally {
      await second.close();
    }
  });
});
