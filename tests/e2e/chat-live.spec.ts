// Teams messages as they arrive (docs/CHAT.md → Live messages): the fake Teams calls the real
// sync server (server/), which tells the app, which fetches what changed.
import type { Page } from "@playwright/test";
import { test, expect, muteChatNotifications, openSettings, snap, waitForQuiet, waitForSyncIdle, toasts } from "./fixtures";
import { bubble, chatRequests, chatRow, closeWindow, connected, open, openWindow } from "./chatWindow";
import { launchApp, signIn } from "../harness/app.ts";
import { LAUNCH_CHAT, SAM, SAM_CHAT, TRIO_CHAT } from "../harness/fake-chat.ts";
import { flakyRoute, startSyncServer, type SyncServer } from "../harness/sync-server.ts";

const PASSPHRASE = "correct horse battery staple";

const it = test.extend<{ server: SyncServer }>({
  server: async ({ fake }, use) => {
    const server = await startSyncServer({ authorityUrl: fake.authorityUrl });
    await use(server);
    await server.close();
  },
});

const invoke = <T = any>(page: Page, cmd: string, args?: Record<string, unknown>): Promise<T> =>
  page.evaluate(([c, a]) => (window as any).__TAURI_INTERNALS__.invoke(c, a), [cmd, args] as const);

/** Turns settings sync on: the first device makes the sync account, others join it. */
async function syncOn(page: Page, url: string) {
  const { pending } = await invoke(page, "settings_sync_connect", { server: url }).then(() => invoke(page, "settings_sync_status"));
  if (pending === "join") return invoke(page, "settings_sync_join", { secret: PASSPHRASE });
  const { accounts } = await invoke(page, "settings_sync_status");
  await invoke(page, "settings_sync_create", { accountId: accounts[0].accountId, passphrase: PASSPHRASE });
}

const live = (w: Page, state = "live") => expect(w.getByTestId("chat-refresh")).toHaveAttribute("data-live", state, { timeout: 30_000 });

it("messages, edits and reactions show as they happen, and only what changed is fetched", async ({ inbox: page, app, fake, server }, testInfo) => {
  await syncOn(page, server.url);
  const w = await connected(app);
  await live(w);
  expect([...fake.chats.subscriptions.values()].map((s) => s.notificationUrl.startsWith(`${server.url}/v1/hooks/`))).toEqual([true]);
  await open(w, SAM_CHAT);
  await waitForQuiet(fake);

  let before = fake.state.requests.length;
  const m = fake.chats.receive(SAM_CHAT, "<p>Are you there?</p>");
  await expect(bubble(w, "Are you there?")).toBeInViewport();
  await expect(chatRow(w, SAM_CHAT)).toContainText("Are you there?");
  // It's on screen, so it's read. The line stays where reading had stopped before.
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("data-unread", "false");
  await expect(w.getByTestId("chat-new-line").locator("+ *")).toContainText("Can you look before lunch?");
  await waitForQuiet(fake);
  expect(chatRequests(fake, before).filter((r) => r.method === "GET").map((r) => decodeURIComponent(r.path)).sort()).toEqual([`/v1.0/chats/${SAM_CHAT}/messages`, "/v1.0/me/chats"]);

  fake.chats.react(SAM_CHAT, m.id, "❤️", SAM);
  await expect(bubble(w, "Are you there?").getByTestId("chat-reaction")).toHaveText("❤️ 1");
  fake.chats.change(SAM_CHAT, m.id, (x) => (x.body.content = "<p>Never mind!</p>"));
  await expect(bubble(w, "Never mind!")).toBeVisible();

  // Somebody writing brings a chat back from Done, on top.
  fake.chats.receive(TRIO_CHAT, "<p>Friday works</p>", "Jo O'Brien");
  await expect(w.getByTestId("chat-row").first()).toHaveAttribute("data-chat-id", TRIO_CHAT);
  await expect(chatRow(w, TRIO_CHAT)).toHaveAttribute("data-unread", "true");
  await snap(w, testInfo, "chat-live");

  // One I send from here is announced as well. It shows once, and isn't fetched again.
  await waitForQuiet(fake);
  before = fake.state.requests.length;
  await w.getByTestId("chat-input").fill("On my way");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "On my way")).toHaveCount(1);
  await w.waitForTimeout(2000);
  await expect(bubble(w, "On my way")).toHaveCount(1);
  expect(chatRequests(fake, before).map((r) => r.method)).toEqual(["POST"]);

  // And with nothing going on, nothing is asked.
  before = fake.state.requests.length;
  await w.waitForTimeout(4000);
  expect(chatRequests(fake, before)).toEqual([]);

  // What the server knows, and doesn't.
  const stored = server.databaseBytes().toString("latin1") + server.log();
  for (const secret of ["Are you there?", SAM_CHAT, SAM.id]) expect(stored, `${secret} is on the server`).not.toContain(secret);
});

it("scrolled up, a new message waits below and says so", async ({ inbox: page, app, fake, server }, testInfo) => {
  await syncOn(page, server.url);
  const w = await connected(app);
  await live(w);
  await open(w, SAM_CHAT);
  const messages = w.getByTestId("chat-messages");
  await messages.evaluate((el) => (el.scrollTop = -600));
  await expect(w.getByTestId("chat-latest")).toHaveAttribute("data-below", "false");
  const at = await bubble(w, "History 5").first().evaluate((el) => el.getBoundingClientRect().top);
  fake.chats.receive(SAM_CHAT, "<p>Down here</p>");
  await expect(w.getByTestId("chat-latest")).toHaveAttribute("data-below", "true");
  const moved = (await bubble(w, "History 5").first().evaluate((el) => el.getBoundingClientRect().top)) - at;
  expect(Math.abs(moved), "what's being read stays put").toBeLessThan(2);
  await snap(w, testInfo, "chat-live-below");
  await w.getByTestId("chat-latest").click();
  await expect(bubble(w, "Down here")).toBeInViewport();
});

it("with the window closed, new messages are announced; a muted chat only when it names me", async ({ inbox: page, app, fake, server }, testInfo) => {
  await syncOn(page, server.url);
  let w = await connected(app);
  await live(w);
  await w.keyboard.press("j");
  await expect(chatRow(w, LAUNCH_CHAT)).toHaveAttribute("aria-selected", "true");
  await w.keyboard.press("m");
  await expect(chatRow(w, LAUNCH_CHAT).getByLabel("Muted")).toBeVisible();
  await snap(w, testInfo, "chat-muted");
  await closeWindow(w, app);
  expect(await toasts(app), "nothing that was there already").toEqual([]);

  fake.chats.receive(SAM_CHAT, "<p>Lunch?</p>");
  await expect.poll(() => toasts(app)).toEqual([{ title: "Sam Carter", body: "Lunch?" }]);
  fake.chats.receive(TRIO_CHAT, "<p>Yes please</p>", "Jo O'Brien");
  await expect.poll(() => toasts(app)).toHaveLength(2);
  expect((await toasts(app))[1]).toEqual({ title: "Jo O'Brien in Sam, Jo", body: "Yes please" });
  // Mine, from my phone.
  fake.chats.receive(SAM_CHAT, "<p>See you there</p>", fake.chats.me.name);
  fake.chats.receive(LAUNCH_CHAT, "<p>Just chatting</p>", "Priya Nair");
  await waitForQuiet(fake);
  const m = fake.chats.receive(LAUNCH_CHAT, "<p>placeholder</p>", "Priya Nair");
  Object.assign(m, { body: { contentType: "html", content: `<p><at id="0">${fake.chats.me.name}</at> need you</p>` }, mentions: [{ id: 0, mentionText: fake.chats.me.name, mentioned: { user: { id: fake.chats.me.id } } }] });
  await expect.poll(async () => (await toasts(app)).slice(2).map((t) => t.title)).toEqual(["Priya Nair in Launch crew"]);

  await openSettings(page, "notifications");
  await snap(page, testInfo, "chat-notifications-setting");
  await muteChatNotifications(page);
  await page.keyboard.press("Escape");
  fake.chats.receive(SAM_CHAT, "<p>Anyone?</p>");
  await waitForQuiet(fake);
  expect(await toasts(app)).toHaveLength(3);
  // It's all there when the window opens, before Teams is asked.
  w = await openWindow(app);
  await expect(chatRow(w, SAM_CHAT)).toContainText("Anyone?");
});

it("a lost connection picks up where it was, and a restarted server is caught up with", async ({ inbox: page, app, fake, server }) => {
  const route = await flakyRoute(server);
  try {
    await syncOn(page, route.url);
    const w = await connected(app);
    await live(w);
    await open(w, LAUNCH_CHAT);
    await waitForQuiet(fake);

    let before = fake.state.requests.length;
    route.cut();
    await live(w, "connecting");
    fake.chats.receive(LAUNCH_CHAT, "<p>While you were out</p>", "Priya Nair");
    await w.waitForTimeout(1500);
    await expect(bubble(w, "While you were out")).toHaveCount(0);
    route.restore();
    await expect(bubble(w, "While you were out")).toBeVisible({ timeout: 20_000 });
    await live(w);
    // The server had kept what was missed: no need to look at everything.
    expect(chatRequests(fake, before).filter((r) => r.query.includes("$top=50") && r.path.endsWith("/me/chats"))).toEqual([]);
    await waitForQuiet(fake);
    before = fake.state.requests.length;
    route.cut();
    route.restore();
    await live(w, "connecting");
    await live(w);
    expect(chatRequests(fake, before), "nothing happened, so nothing is asked").toEqual([]);

    // Microsoft can't reach a server that's down, and the server has forgotten the rest.
    await server.restart(() => void fake.chats.receive(LAUNCH_CHAT, "<p>Into the void</p>", "Priya Nair"));
    await expect(bubble(w, "Into the void")).toBeVisible({ timeout: 30_000 });
    fake.chats.receive(LAUNCH_CHAT, "<p>Back to normal</p>", "Priya Nair");
    await expect(bubble(w, "Back to normal")).toBeVisible();
    expect(fake.chats.subscriptions.size).toBe(1);
  } finally {
    await route.close();
  }
});

it("the subscription is kept going, and made again when Microsoft drops it", async ({ inbox: page, app, fake, server }) => {
  await syncOn(page, server.url);
  const w = await connected(app);
  await live(w);
  await open(w, SAM_CHAT);
  const [first] = fake.chats.subscriptions.values();
  // Three days, not the hour there is without somewhere to send its notices.
  expect(Date.parse(first.expirationDateTime) - Date.now()).toBeGreaterThan(2.9 * 86_400_000);
  first.expirationDateTime = new Date(Date.now() + 60_000).toISOString();
  fake.chats.lifecycle("reauthorizationRequired");
  await expect.poll(() => first.paused).toBe(false);
  expect(Date.parse(first.expirationDateTime) - Date.now()).toBeGreaterThan(2.9 * 86_400_000);
  fake.chats.receive(SAM_CHAT, "<p>Still here</p>");
  await expect(bubble(w, "Still here")).toBeVisible();

  fake.chats.lifecycle("subscriptionRemoved");
  // Nobody hears of this one: it's found by looking, once there's a subscription again.
  fake.chats.receive(SAM_CHAT, "<p>In between</p>");
  await expect(bubble(w, "In between")).toBeVisible({ timeout: 15_000 });
  await expect.poll(() => fake.chats.subscriptions.size).toBe(1);

  // Announced a moment before Teams can say what it is.
  fake.chats.receiveLate(SAM_CHAT, "<p>Slow one</p>");
  await expect(bubble(w, "Slow one")).toBeVisible({ timeout: 10_000 });
});

it("two PCs share a subscription; one leaving doesn't cut the other off, and the last ends it", async ({ inbox: page, app, fake, server }) => {
  test.slow();
  await syncOn(page, server.url);
  const w = await connected(app);
  await live(w);
  await open(w, SAM_CHAT);
  const b = await launchApp({ fake });
  try {
    await signIn(b.page, fake.clientId);
    await waitForSyncIdle(b.page);
    await syncOn(b.page, server.url);
    const wb = await connected(b);
    await live(wb);
    expect(fake.chats.subscriptions.size).toBe(1);
    await open(wb, SAM_CHAT);
    fake.chats.receive(SAM_CHAT, "<p>To both</p>");
    await expect(bubble(w, "To both")).toBeVisible();
    await expect(bubble(wb, "To both")).toBeVisible();

    const [shared] = fake.chats.subscriptions.keys();
    await invoke(b.page, "settings_sync_disable");
    await live(wb, "off");
    await expect.poll(() => [...fake.chats.subscriptions.keys()].filter((id) => id !== shared).length, { timeout: 15_000 }).toBe(1);
    expect(fake.chats.subscriptions.size).toBe(1);
    fake.chats.receive(SAM_CHAT, "<p>Only here</p>");
    await expect(bubble(w, "Only here")).toBeVisible();
    await expect(bubble(wb, "Only here")).toHaveCount(0);
  } finally {
    await b.close();
  }
  const { accounts } = await invoke(page, "settings_sync_status");
  await invoke(page, "sign_out", { accountId: accounts[0].accountId });
  await page.waitForTimeout(2000);
  expect(fake.chats.subscriptions.size).toBe(0);
});

it("when Teams won't have it, the window says so and works as it did", async ({ inbox: page, app, fake, server }, testInfo) => {
  fake.chats.refuse = "Your administrator doesn't allow subscriptions.";
  await syncOn(page, server.url);
  const w = await connected(app);
  await expect(w.getByTestId("chat-live-problem")).toContainText("Your administrator doesn't allow subscriptions (403)", { timeout: 30_000 });
  await snap(w, testInfo, "chat-live-problem");
  await waitForQuiet(fake);
  const before = fake.state.requests.length;
  fake.chats.receive(SAM_CHAT, "<p>Hello?</p>");
  await w.waitForTimeout(3000);
  expect(chatRequests(fake, before)).toEqual([]);
  await w.keyboard.press("Control+r");
  await expect(chatRow(w, SAM_CHAT)).toContainText("Hello?");
});
