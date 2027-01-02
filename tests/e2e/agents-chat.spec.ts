// An agent asks for something in a chat, and you decide on the card (docs/AGENT-ACCESS.md,
// Approvals). What the services hear is looked at here. The rules are in
// src-tauri/src/agent/chat_requests_tests.rs.
import type { Page } from "@playwright/test";
import { letAgentsWrite, snap, test, expect, toasts } from "./fixtures";
import { bubble, chatPages, chatRequests, chatRow, closeWindow, connected, open, openWindow, type App } from "./chatWindow";
import { agentCli, waitForKeyboard } from "../harness/app.ts";
import { SAM_CHAT } from "../harness/fake-chat.ts";
import { ROSA, startFakeWhatsApp } from "../harness/fake-whatsapp.ts";

const asking = (app: App) => async (...args: string[]) => (await agentCli(app, ...args)).answer;
type Ask = ReturnType<typeof asking>;
/** Approving is the answer. Teams or the phone has it a moment later. */
const gone = (ask: Ask, request: string) => expect.poll(async () => (await ask("request", request)).delivery, { timeout: 15_000 }).toBe("sent");

const bar = (page: Page) => page.getByTestId("agent-requests");
async function look(page: Page) {
  await expect(bar(page)).toBeVisible();
  await bar(page).getByTestId("agent-requests-open").click();
  await expect(page.getByTestId("request-page")).toHaveAttribute("data-loaded", "true");
}
/** What Teams was asked to do. */
const wrote = (fake: Parameters<typeof chatRequests>[0], since: number) => chatRequests(fake, since).filter((r) => r.method !== "GET");

test("a Teams message goes once you approve it, and shows in the chat window", async ({ inbox: page, app, fake }, testInfo) => {
  const w = await connected(app);
  await open(w, SAM_CHAT);
  await w.getByTestId("chat-input").fill("Half a");
  await letAgentsWrite(page, "mail:1", "teams:1");
  const ask = asking(app);
  const [chat] = (await ask("chats", "sam carter")).chats;
  const answers = (await ask("chat", chat.chat)).messages.at(-1);
  const since = fake.state.requests.length;
  const answer = ask("chat-send", chat.chat, "--last", chat.last, "--text", "Friday works", "--answer", answers.id);
  await page.bringToFront();
  await look(page);
  await expect(page.getByTestId("request-chat")).toContainText("Sam Carter");
  await expect(page.getByTestId("request-text")).toContainText("Friday works");
  await expect(page.getByTestId("request-original")).toContainText("Can you look before lunch?");
  await snap(page, testInfo, "agent-request-chat");
  expect(wrote(fake, since)).toEqual([]);
  await page.keyboard.press("Control+Enter");
  const { request, state } = await answer;
  expect(state).toBe("approved");
  await expect(bubble(w, "Friday works").getByTestId("chat-quote")).toContainText("Can you look before lunch?");
  await expect(w.getByTestId("chat-input")).toHaveValue("Half a");
  await expect(chatRow(w, SAM_CHAT)).toContainText("Friday works");
  await gone(ask, request);
  expect(wrote(fake, since).filter((r) => r.path.endsWith("replyWithQuote"))).toHaveLength(1);
});

test("a reaction and marking a chat as read go to Teams when you say so", async ({ inbox: page, app, fake }, testInfo) => {
  const w = await connected(app);
  await closeWindow(w, app);
  await letAgentsWrite(page, "mail:1", "teams:1");
  const ask = asking(app);
  const [chat] = (await ask("chats", "sam carter")).chats;
  expect(chat.unread).toBe(true);
  const last = (await ask("chat", chat.chat)).messages.at(-1);
  const since = fake.state.requests.length;

  const reading = ask("chat-mark-read", chat.chat, "--last", chat.last);
  await look(page);
  await expect(page.getByTestId("request-read")).toBeVisible();
  await expect(page.getByTestId("request-recent")).toContainText("Can you look before lunch?");
  await snap(page, testInfo, "agent-request-read");
  expect(wrote(fake, since)).toEqual([]);
  await page.getByTestId("request-send").click();
  const read = await reading;
  expect(read.state).toBe("approved");
  await gone(ask, read.request);
  expect(wrote(fake, since).map((r) => r.path.split("/").at(-1))).toEqual(["markChatReadForUser"]);
  expect((await ask("chats", "sam carter")).chats[0].unread).toBe(false);

  const reacting = ask("chat-react", chat.chat, last.id, "🎉");
  await look(page);
  await expect(page.getByTestId("request-reaction")).toContainText("🎉");
  await snap(page, testInfo, "agent-request-react");
  await page.keyboard.press("Control+Enter");
  const reacted = await reacting;
  expect(reacted.state).toBe("approved");
  await gone(ask, reacted.request);
  expect(wrote(fake, since).map((r) => r.path.split("/").at(-1))).toEqual(["markChatReadForUser", "setReaction"]);
  expect((await ask("chat", chat.chat)).messages.at(-1).reactions).toMatchObject([{ emoji: "🎉" }]);
});

test("a message you'd rather finish yourself goes in the chat's box", async ({ inbox: page, app, fake }) => {
  const w = await connected(app);
  await closeWindow(w, app);
  await letAgentsWrite(page, "mail:1", "teams:1");
  const ask = asking(app);
  const [chat] = (await ask("chats", "sam carter")).chats;
  const since = fake.state.requests.length;
  const answer = ask("chat-send", chat.chat, "--last", chat.last, "--text", "Friday works");
  await look(page);
  await page.keyboard.press("e");
  expect((await answer).state).toBe("taken_over");
  await expect.poll(() => chatPages(app).length, { timeout: 20_000 }).toBe(1);
  const again = chatPages(app)[0];
  await waitForKeyboard(again);
  await expect(again.getByTestId("chat-thread")).toHaveAttribute("data-chat-id", SAM_CHAT);
  await expect(again.getByTestId("chat-input")).toHaveValue("Friday works");
  await expect(again.getByTestId("chat-input")).toBeFocused();
  expect(wrote(fake, since).filter((r) => r.path.endsWith("/messages"))).toEqual([]);
});

const withPhone = test.extend<{ handset: Awaited<ReturnType<typeof startFakeWhatsApp>> }>({
  // eslint-disable-next-line no-empty-pattern
  handset: async ({}, use) => {
    const phone = await startFakeWhatsApp();
    await use(phone);
    await phone.close();
  },
  appEnv: async ({ handset }, use) => use({ PEETMAIL_WHATSAPP_URL: handset.url }),
});

withPhone("WhatsApp hears nothing from an agent until you approve it", async ({ inbox: page, app, handset: phone }, testInfo) => {
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-whatsapp").click();
  const before = phone.session();
  await w.getByTestId("chat-link-start").click();
  await phone.linking(before);
  await phone.happen({ type: "code", code: "2@one,two,three" });
  await phone.link();
  await expect(w.getByTestId("chat-link")).toHaveCount(0);
  await expect(chatRow(w, ROSA)).toContainText("Rosa Diaz");
  await closeWindow(w, app);
  await letAgentsWrite(page, "mail:1", "whatsapp:1");
  const ask = asking(app);
  const [chat] = (await ask("chats", "rosa")).chats;

  const reading = ask("chat-mark-read", chat.chat, "--last", chat.last);
  await look(page);
  await snap(page, testInfo, "agent-request-whatsapp-read");
  const sending = ask("chat-send", chat.chat, "--last", chat.last, "--text", "On my way");
  await expect(page.getByTestId("request-place")).toContainText("1 of 2");
  expect([phone.of("read"), phone.of("send")]).toEqual([[], []]);
  await page.keyboard.press("Control+Enter");
  await gone(ask, (await reading).request);
  await expect.poll(() => phone.of("read").map((c) => [c.chat, c.ids])).toEqual([[ROSA, ["R5"]]]);
  expect(phone.of("send")).toEqual([]);

  await look(page);
  await expect(page.getByTestId("request-text")).toContainText("On my way");
  await page.keyboard.press("Control+Enter");
  await gone(ask, (await sending).request);
  expect(phone.of("send")).toMatchObject([{ chat: ROSA, text: "On my way", quote: null }]);

  // One that WhatsApp turns down stays in the chat, and you hear of it with the window closed.
  phone.refuse = (c) => (c.op === "send" ? "403" : null);
  const again = ask("chat-send", chat.chat, "--last", (await ask("chats", "rosa")).chats[0].last, "--text", "Or not");
  await look(page);
  await page.keyboard.press("Control+Enter");
  const { request } = await again;
  await expect.poll(async () => (await ask("request", request)).delivery, { timeout: 15_000 }).toBe("failed");
  await expect.poll(async () => (await toasts(app)).map((t) => t.title)).toContain("Your message to Rosa Diaz wasn't sent");
  expect(phone.of("send")).toHaveLength(1);
});
