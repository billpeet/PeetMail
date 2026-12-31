// WhatsApp in the chat window (docs/CHAT.md → WhatsApp), with a fake phone on the other end.
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { test, expect, snap, toasts, clickNotification } from "./fixtures";
import { bubble, chatPages, chatRow, closeWindow, connected, hold, open, openWindow, type App } from "./chatWindow";
import { killTree, launchApp } from "../harness/app.ts";
import { SAM_CHAT } from "../harness/fake-chat.ts";
import { FAMILY, HIDDEN, ME, NEWCOMER, ROSA, startFakeWhatsApp, TOM } from "../harness/fake-whatsapp.ts";
import { PIXEL_PNG } from "../harness/fixtures.ts";

type Phone = Awaited<ReturnType<typeof startFakeWhatsApp>>;

const it = test.extend<{ handset: Phone }>({
  // eslint-disable-next-line no-empty-pattern
  handset: async ({}, use) => {
    const phone = await startFakeWhatsApp();
    await use(phone);
    await phone.close();
  },
  appEnv: async ({ handset }, use) => use({ PEETMAIL_WHATSAPP_URL: handset.url }),
});

/** Goes through the dialog, and the phone scans the code. */
async function link(w: Page, phone: Phone) {
  const before = phone.session();
  await w.getByTestId("chat-link-start").click();
  await phone.linking(before);
  await phone.happen({ type: "code", code: "2@one,two,three" });
  await expect(w.getByTestId("chat-link-code")).toBeVisible();
  await phone.link();
  await expect(w.getByTestId("chat-link")).toHaveCount(0);
}

const account = (w: Page) => w.locator("[data-testid=chat-account][data-account-id^=whatsapp]");

/** The chat window with a phone linked; Teams isn't connected. */
async function linked(app: App, phone: Phone): Promise<Page> {
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-whatsapp").click();
  await link(w, phone);
  await expect(chatRow(w, ROSA)).toContainText("Rosa Diaz");
  return w;
}

it("a phone is linked with a code, and its messages come along", async ({ inbox: _, app, handset: phone }, testInfo) => {
  const w = await openWindow(app);
  await snap(w, testInfo, "whatsapp-connect");
  await w.getByTestId("chat-connect-whatsapp").click();
  await expect(w.getByTestId("chat-link")).toContainText("could restrict or ban your number");
  await snap(w, testInfo, "whatsapp-link");
  expect(phone.session(), "nothing starts before the user says so").toBe(0);
  await w.keyboard.press("Enter");
  await phone.linking();
  await phone.happen({ type: "code", code: "2@one,two,three" });
  await expect(w.getByTestId("chat-link-code").locator("path")).toHaveAttribute("d", /^M4 4h1v1h-1z/);
  await snap(w, testInfo, "whatsapp-link-code");
  await phone.link();

  await expect(w.getByTestId("chat-row")).toHaveCount(2);
  await expect(chatRow(w, ROSA)).toContainText("See you at noon");
  await expect(chatRow(w, ROSA)).toHaveAttribute("data-unread", "true");
  await expect(account(w)).toHaveText(/WhatsApp\s*\+61400000001/);
  await open(w, FAMILY);
  await expect(bubble(w, "Who has the keys?").first()).toContainText("Tommy");
  // Text stays text, and people go by the names the phone has for them.
  await expect(bubble(w, "Good <b>morning</b>")).toContainText("Aunt May");
  await expect(bubble(w, "does").locator("at[data-me]")).toHaveText("You");
  await expect(bubble(w, "does").getByTestId("chat-quote")).toContainText("Tommy");
  await snap(w, testInfo, "whatsapp-group");

  await open(w, ROSA);
  await expect(bubble(w, "Are you coming on Sunday?").locator("strong")).toHaveText("coming");
  await expect(bubble(w, "And the view").locator("img")).toHaveAttribute("src", /^data:image\/png/);
  await bubble(w, "Trains.pdf").getByTestId("chat-attachment").click();
  await expect.poll(() => (existsSync(join(app.dataDir, "opened.txt")) ? readFileSync(join(app.dataDir, "opened.txt"), "utf8") : "")).toContain("Trains.pdf");
  await snap(w, testInfo, "whatsapp-chat");
  // Read here, so Rosa's told: once, and only about what was unread.
  await expect.poll(() => phone.of("read").map((c) => [c.chat, c.ids])).toEqual([[ROSA, ["R5"]]]);

  // What's archived on the phone is done.
  await w.keyboard.press("Tab");
  await expect(w.getByTestId("chat-row")).toHaveText(/\+61400000004/);
});

it("sending, answering, reacting, editing and deleting reach the phone once each", async ({ inbox: _, app, handset: phone }, testInfo) => {
  const w = await linked(app, phone);
  await open(w, FAMILY);
  const input = w.getByTestId("chat-input");
  await input.fill("@Tom");
  await w.getByTestId("chat-mention").click();
  await input.pressSequentially("ask Rosa");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "ask Rosa").locator("at")).toHaveText("Tommy");
  await expect(bubble(w, "ask Rosa")).toHaveAttribute("data-state", "sent");
  expect(phone.of("send")).toMatchObject([{ chat: FAMILY, text: "@61400000003 ask Rosa", mentions: [TOM], quote: null }]);

  await open(w, ROSA);
  await w.keyboard.press("q");
  await input.fill("Perfect");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "Perfect").getByTestId("chat-quote")).toContainText("See you at noon");
  await expect(bubble(w, "Perfect")).toHaveAttribute("data-state", "sent");
  expect(phone.of("send")[1]).toMatchObject({ chat: ROSA, text: "Perfect", quote: { id: "R5", from: ROSA, text: "See you at noon" } });

  // One reaction each: another takes its place.
  await bubble(w, "See you at noon").first().hover();
  await bubble(w, "See you at noon").first().getByTestId("chat-react").click();
  await w.getByTestId("chat-reaction-choice").nth(0).click();
  await expect(bubble(w, "See you at noon").first().getByTestId("chat-reaction")).toHaveText("👍 1");
  await bubble(w, "See you at noon").first().getByTestId("chat-react").click();
  await w.getByTestId("chat-reaction-choice").nth(1).click();
  await expect(bubble(w, "See you at noon").first().getByTestId("chat-reaction")).toHaveText("❤️ 1");
  await expect.poll(() => phone.of("react").map((c) => c.emoji)).toEqual(["👍", "❤️"]);

  await input.fill("Bringing cake");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "Bringing cake")).toHaveAttribute("data-state", "sent");
  await bubble(w, "Bringing cake").hover();
  await bubble(w, "Bringing cake").getByTestId("chat-edit").click();
  await input.fill("Bringing pie");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "Bringing pie").getByTestId("chat-edited")).toBeVisible();
  // Older than WhatsApp takes changes for.
  await bubble(w, "Are you coming").hover();
  await bubble(w, "Are you coming").getByTestId("chat-edit").click();
  await expect(w.getByTestId("chat-toast")).toContainText("takes changes for 15 minutes");

  await bubble(w, "Bringing pie").hover();
  await bubble(w, "Bringing pie").getByTestId("chat-delete").click();
  await expect(w.getByTestId("chat-ask-delete")).toBeVisible();
  await snap(w, testInfo, "whatsapp-delete");
  await w.keyboard.press("Escape");
  await expect(w.getByTestId("chat-ask-delete")).toHaveCount(0);
  expect(phone.of("revoke")).toEqual([]);
  await bubble(w, "Bringing pie").getByTestId("chat-delete").click();
  await w.keyboard.press("Enter");
  await expect(bubble(w, "Message deleted")).toHaveCount(1);
  await expect.poll(() => phone.of("revoke").length).toBe(1);
  await expect(w.getByTestId("chat-undo")).toHaveCount(0);
  expect(phone.of("edit")).toHaveLength(1);
});

it("one that didn't go says so, and goes on the next try as the same message", async ({ inbox: _, app, handset: phone }) => {
  const w = await linked(app, phone);
  await open(w, ROSA);
  phone.fail = /send/;
  await w.getByTestId("chat-input").fill("Hello?");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-send-error")).toBeVisible();
  phone.fail = null;
  await w.getByTestId("chat-retry").click();
  await expect(bubble(w, "Hello?")).toHaveAttribute("data-state", "sent");
  await expect(bubble(w, "Hello?")).toHaveCount(1);
  expect(phone.of("send")).toHaveLength(1);
  const ids = phone.tried.filter((c) => c.op === "send").map((c) => c.id);
  expect(ids, "so whoever has it already doesn't see it twice").toEqual([ids[0], ids[0]]);
});

it("what WhatsApp turns down isn't shown as sent, or as deleted", async ({ inbox: _, app, handset: phone }) => {
  const w = await linked(app, phone);
  await open(w, ROSA);
  phone.refuse = (c) => (c.op === "send" ? "463" : null);
  await w.getByTestId("chat-input").fill("Anyone?");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-send-error")).toContainText("doesn't let you write to this person at the moment");
  await expect(bubble(w, "Anyone?")).toHaveAttribute("data-state", "failed");
  phone.refuse = (c) => (c.op === "revoke" ? "404" : null);
  await w.getByTestId("chat-retry").click();
  await expect(bubble(w, "Anyone?")).toHaveAttribute("data-state", "sent");
  await bubble(w, "Anyone?").hover();
  await bubble(w, "Anyone?").getByTestId("chat-delete").click();
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-toast")).toContainText("Couldn't delete it");
  await expect(bubble(w, "Anyone?")).toHaveAttribute("data-state", "sent");
});

it("of two pictures each is there once it has gone, and only the other is tried again", async ({ inbox: _, app, handset: phone }) => {
  const w = await linked(app, phone);
  await open(w, ROSA);
  await w.getByTestId("chat-input").evaluate((el, png) => {
    const bytes = Uint8Array.from(atob(png), (c) => c.charCodeAt(0));
    const files = new DataTransfer();
    for (const name of ["one.png", "two.png"]) files.items.add(new File([bytes], name, { type: "image/png" }));
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: files, bubbles: true, cancelable: true }));
  }, PIXEL_PNG);
  await expect(w.getByTestId("chat-picture")).toHaveCount(2);
  let n = 0;
  phone.refuse = (c) => (c.op === "send" && ++n === 2 ? "503" : null);
  await w.getByTestId("chat-input").fill("Both of them");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-send-error")).toBeVisible();
  await expect(bubble(w, "Both of them").and(w.locator("[data-state=sent]"))).toHaveCount(1);
  phone.refuse = null;
  await w.getByTestId("chat-retry").click();
  await expect(w.getByTestId("chat-send-error")).toHaveCount(0);
  await expect.poll(() => phone.of("send").map((c) => c.text)).toEqual(["Both of them", null]);
  expect(new Set(phone.of("send").map((c) => c.id)).size).toBe(2);
  // One that came from Rosa, and these.
  await expect(w.getByTestId("chat-message").locator("img")).toHaveCount(3);
});

it("groups are looked up one at a time, and coming and going isn't a reason to", async ({ inbox: _, app, handset: phone }) => {
  const w = await linked(app, phone);
  const groups = [1, 2, 3].map((g) => `12036300000000${g}000@g.us`);
  await phone.happen(...groups.map((chat, i) => ({ type: "messages", messages: [{ chat, id: `G${i}`, from: TOM, at: Math.floor(Date.now() / 1000), text: `Hello ${i}` }] })));
  await expect.poll(() => phone.of("group").length, { timeout: 15_000 }).toBe(3);
  const when = phone.of("group").map((c) => c.when);
  for (const i of [1, 2]) expect(when[i] - when[i - 1]).toBeGreaterThan(900);
  await phone.receive(groups[0], "Again", { from: TOM });
  await w.waitForTimeout(1_500);
  expect(phone.of("group")).toHaveLength(3);
});

it("a chat goes on under the number once that's known, and a file goes when its message does", async ({ inbox: _, app, handset: phone }) => {
  const w = await linked(app, phone);
  await phone.receive(HIDDEN, "It's May", { document: "Plan.pdf" });
  await open(w, HIDDEN);
  await w.getByTestId("chat-input").fill("Which M");
  await w.getByTestId("chat-input").press("End");
  const may = "61400000005@s.whatsapp.net";
  await phone.happen({ type: "contact", id: may, name: "Aunt May", lid: HIDDEN });
  await expect(w.getByTestId("chat-thread")).toHaveAttribute("data-chat-id", may);
  await expect(chatRow(w, HIDDEN)).toHaveCount(0);
  await expect(w.getByTestId("chat-input")).toHaveValue("Which M");
  // Still typing: none of it goes to the keys (a, m, e…).
  await w.keyboard.type("ay, me or em?");
  await expect(w.getByTestId("chat-input")).toHaveValue("Which May, me or em?");

  await bubble(w, "Plan.pdf").getByTestId("chat-attachment").click();
  const log = join(app.dataDir, "opened.txt");
  await expect.poll(() => (existsSync(log) ? readFileSync(log, "utf8") : "")).toContain("Plan.pdf");
  const copy = readFileSync(log, "utf8").trim().split("\n").at(-1)!;
  expect(existsSync(copy)).toBe(true);
  await phone.receive(HIDDEN, "", { revoke: "IN1" });
  await expect(bubble(w, "Message deleted")).toHaveCount(1);
  await expect.poll(() => existsSync(copy)).toBe(false);
});

it("told to slow down, it stops", async ({ inbox: _, app, handset: phone }) => {
  const w = await linked(app, phone);
  phone.end({ type: "limited" });
  await expect(w.getByTestId("chat-live-problem")).toContainText("asking too much");
  await expect(w.getByTestId("chat-reconnect")).toBeVisible();
});

it("messages show as they arrive, and are counted while their account is hidden", async ({ inbox: page, app, handset: phone }, testInfo) => {
  let w = await connected(app);
  await w.getByTestId("chat-link-whatsapp").click();
  await link(w, phone);
  await expect(chatRow(w, ROSA)).toBeVisible();
  await expect(w.getByTestId("chat-link-whatsapp"), "one is enough to offer").toHaveCount(0);
  await open(w, ROSA);
  const id = await phone.receive(ROSA, "On my way");
  await expect(bubble(w, "On my way")).toBeInViewport();
  await phone.receive(ROSA, "", { edit: [id, "Nearly there"] });
  await expect(bubble(w, "Nearly there").getByTestId("chat-edited")).toBeVisible();
  await phone.receive(ROSA, "", { revoke: id });
  await expect(bubble(w, "Message deleted")).toHaveCount(1);

  await account(w).click();
  await expect(account(w)).toHaveAttribute("data-hidden", "true");
  await expect(chatRow(w, SAM_CHAT)).toBeVisible();
  await expect(chatRow(w, ROSA)).toHaveCount(0);
  await expect(w.getByTestId("chat-thread"), "nothing's left open that isn't in the list").toHaveCount(0);
  await expect(account(w).getByTestId("chat-account-unread")).toHaveCount(0);
  await phone.receive(FAMILY, "Dinner?", { from: TOM });
  await expect(account(w).getByTestId("chat-account-unread")).toHaveText("1");
  await expect(chatRow(w, FAMILY)).toHaveCount(0);
  await snap(w, testInfo, "whatsapp-hidden");

  // Hidden is remembered. A notification from there brings it back.
  await closeWindow(w, app);
  w = await openWindow(app);
  await expect(chatRow(w, SAM_CHAT)).toBeVisible();
  await expect(account(w)).toHaveAttribute("data-hidden", "true");
  await expect(chatRow(w, ROSA)).toHaveCount(0);
  await closeWindow(w, app);
  await phone.receive(ROSA, "Anybody home?");
  await expect.poll(async () => (await toasts(app)).map((t) => [t.title, t.body])).toContainEqual(["Rosa Diaz", "Anybody home?"]);
  const told = (await toasts(app)).find((t) => t.title === "Rosa Diaz")!;
  await clickNotification(page, { chat: true, chatAccount: `whatsapp:${phone.session()}` });
  expect(told).toBeTruthy();
  await expect.poll(() => chatPages(app).length, { timeout: 20_000 }).toBe(1);
  w = chatPages(app)[0];
  await expect(chatRow(w, ROSA)).toContainText("Anybody home?", { timeout: 15_000 });
  await expect(chatRow(w, SAM_CHAT)).toBeVisible();
});

it("Teams and WhatsApp share one list, and what's written goes where the chat is", async ({ inbox: _, app, handset: phone, fake }, testInfo) => {
  const w = await connected(app);
  await w.getByTestId("chat-link-whatsapp").click();
  await link(w, phone);
  await expect(chatRow(w, ROSA)).toBeVisible();
  await expect(chatRow(w, SAM_CHAT)).toBeVisible();
  // The latest on top, whichever it's from.
  await phone.receive(FAMILY, "Lunch at one?", { from: TOM });
  await expect(w.getByTestId("chat-row").first()).toHaveAttribute("data-chat-id", FAMILY);
  const dot = (row: ReturnType<typeof chatRow>) => row.getByTestId("chat-account-dot").evaluate((e) => getComputedStyle(e).backgroundColor);
  expect(await dot(chatRow(w, FAMILY))).toBe(await dot(chatRow(w, ROSA)));
  expect(await dot(chatRow(w, FAMILY))).not.toBe(await dot(chatRow(w, SAM_CHAT)));

  const posted = () => fake.state.requests.filter((r) => r.method === "POST" && r.path.endsWith("/messages")).length;
  const write = async (text: string) => {
    await w.getByTestId("chat-input").fill(text);
    await w.keyboard.press("Enter");
    await expect(bubble(w, text)).toHaveAttribute("data-state", "sent");
  };
  await open(w, ROSA);
  await expect(w.getByTestId("chat-service")).toContainText("WhatsApp");
  await write("To the phone");
  expect([posted(), phone.of("send").length]).toEqual([0, 1]);
  await open(w, SAM_CHAT);
  await expect(w.getByTestId("chat-service")).toContainText("Teams");
  await write("To the office");
  expect([posted(), phone.of("send").length]).toEqual([1, 1]);
  await snap(w, testInfo, "whatsapp-combined");

  // One search for both, and so is starting a chat.
  await w.getByTestId("chat-messages").click();
  await w.keyboard.press("Control+k");
  await w.keyboard.type("lunch");
  await expect(w.getByTestId("chat-jump-item").filter({ hasText: "Lunch at one?" })).toHaveCount(1);
  await expect(w.getByTestId("chat-jump-item").filter({ hasText: "before lunch" })).toHaveCount(1);
  await snap(w, testInfo, "whatsapp-combined-search");
  await w.keyboard.press("Escape");
  await w.keyboard.press("c");
  await w.getByTestId("chat-new-input").fill("tom");
  await expect(w.getByTestId("chat-new-result").filter({ hasText: "Tommy" })).toContainText("WhatsApp");
  await w.getByTestId("chat-new-input").fill("priya");
  await expect(w.getByTestId("chat-new-result")).toContainText("Teams");
  await snap(w, testInfo, "whatsapp-combined-new");
  await w.keyboard.press("Escape");

  // What Enter opens doesn't change when the slower service answers.
  const kimberly = "61400000010@s.whatsapp.net";
  await phone.happen({ type: "contact", id: kimberly, name: "Kimberly" });
  const answer = hold(fake, /\/users/);
  await w.keyboard.press("/");
  await w.keyboard.type("kim");
  const items = w.getByTestId("chat-jump-item");
  await expect(items.filter({ hasText: "Kimberly" })).toHaveCount(1);
  while ((await items.and(w.locator("[data-active=true]")).textContent())?.includes("Kimberly") === false) await w.keyboard.press("ArrowDown");
  answer();
  await expect(items.filter({ hasText: "Kim Lind" }).and(w.locator("[data-kind=person]"))).toHaveCount(1);
  await expect(items.and(w.locator("[data-active=true]"))).toContainText("Kimberly");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-thread")).toHaveAttribute("data-chat-id", kimberly);
  await w.getByTestId("chat-messages").click();

  // One at a time with a, then all again.
  const seen = [];
  for (let i = 0; i < 3; i++) {
    await w.keyboard.press("a");
    seen.push([await chatRow(w, SAM_CHAT).count(), await chatRow(w, ROSA).count()]);
  }
  expect(seen).toEqual([[1, 0], [0, 1], [1, 1]]);
});

it("a message that disappears does so here", async ({ inbox: _, app, handset: phone }) => {
  const w = await linked(app, phone);
  await open(w, ROSA);
  await phone.receive(ROSA, "Burn after reading", { vanish: 4 });
  await expect(bubble(w, "Burn after reading")).toBeVisible();
  await expect(bubble(w, "Burn after reading")).toHaveCount(0, { timeout: 15_000 });
  await expect(chatRow(w, ROSA)).toContainText("See you at noon");
});

it("a new chat goes by name, or by a number that's looked up once", async ({ inbox: _, app, handset: phone }, testInfo) => {
  const w = await linked(app, phone);
  await w.keyboard.press("c");
  const who = w.getByTestId("chat-new-input");
  await who.fill("tom");
  await expect(w.getByTestId("chat-new-result")).toHaveText(/Tommy/);
  await who.fill("+61 400 000 008");
  await expect(w.getByTestId("chat-new-result")).toHaveCount(1);
  expect(phone.of("lookUp"), "not while typing").toEqual([]);
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-new-error")).toHaveText("+61400000008 isn't on WhatsApp.");
  await expect(w.getByTestId("chat-new-person")).toHaveCount(0);
  await snap(w, testInfo, "whatsapp-new-chat");
  await who.fill("+61 400 000 009");
  await expect(w.getByTestId("chat-new-result")).toHaveCount(1);
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-thread")).toHaveAttribute("data-chat-id", NEWCOMER);
  await w.getByTestId("chat-input").fill("Hi, it's me");
  await w.keyboard.press("Enter");
  await expect.poll(() => phone.of("send").map((c) => [c.chat, c.text])).toEqual([[NEWCOMER, "Hi, it's me"]]);
  expect(phone.of("lookUp")).toHaveLength(2);
});

it("restricted by WhatsApp, it stops and stays stopped until the user says so", async ({ inbox: _, app, handset: phone, fake }, testInfo) => {
  const w = await linked(app, phone);
  const first = phone.session();
  phone.end({ type: "banned", seconds: 3600 });
  await expect(w.getByTestId("chat-live-problem")).toContainText("restricted your number until");
  await snap(w, testInfo, "whatsapp-restricted");
  await expect(chatRow(w, ROSA), "what's here stays").toBeVisible();
  killTree(app.proc.pid);
  const asked = phone.calls.length;

  const again = await launchApp({ fake, dataDir: app.dataDir, extraEnv: { PEETMAIL_WHATSAPP_URL: phone.url } });
  try {
    await expect(again.page.getByTestId("inbox")).toBeVisible({ timeout: 15_000 });
    const w2 = await openWindow(again);
    await expect(w2.getByTestId("chat-live-problem")).toContainText("restricted your number until");
    expect(phone.calls.length).toBe(asked);
    await w2.getByTestId("chat-reconnect").click();
    await expect(w2.getByTestId("chat-refresh")).toHaveAttribute("data-live", "connecting");
    await phone.happen({ type: "connected" });
    await expect(w2.getByTestId("chat-live-problem")).toHaveCount(0);
    expect(phone.session(), "the same link").toBe(first);
  } finally {
    await again.close();
  }
});

it("let go by the phone, it keeps the messages and is linked again; unlinking can delete them", async ({ inbox: _, app, handset: phone }, testInfo) => {
  const w = await linked(app, phone);
  await open(w, ROSA);
  phone.end({ type: "loggedOut" });
  await expect(w.getByTestId("chat-live-problem")).toContainText("isn't linked to your phone any more");
  await expect(bubble(w, "See you at noon")).toBeVisible();
  await w.getByTestId("chat-reconnect").click();
  await link(w, phone);
  await expect(chatRow(w, ROSA)).toBeVisible();
  await expect(account(w), "one account, not two").toHaveCount(1);
  await expect(w.getByTestId("chat-live-problem")).toHaveCount(0);
  await open(w, ROSA);
  await expect(bubble(w, "See you at noon"), "each message once").toHaveCount(1);

  await w.getByTestId("chat-unlink").click();
  await w.getByTestId("chat-unlink-forget").check();
  await snap(w, testInfo, "whatsapp-unlink");
  await w.getByTestId("chat-ask-unlink-yes").click();
  await expect(w.getByTestId("chat-connect")).toBeVisible();
  expect(phone.of("unlink")).toHaveLength(1);
  killTree(app.proc.pid);
  // Gone from the file as well, not just from view.
  expect(existsSync(join(app.dataDir, "chat.db"))).toBe(true);
  for (const f of ["chat.db", "chat.db-wal"].map((f) => join(app.dataDir, f)).filter(existsSync)) {
    expect(readFileSync(f).toString("latin1"), f).not.toContain("See you at noon");
  }
});
