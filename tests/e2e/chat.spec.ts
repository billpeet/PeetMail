// Teams chat (experimental), in its own window: docs/CHAT.md. The fake Teams is
// tests/harness/fake-chat.ts.
import { test, expect, openSettings, snap, waitForQuiet } from "./fixtures";
import { isChat, waitForKeyboard } from "../harness/app.ts";
import { JO, LAUNCH_CHAT, SAM_CHAT, TRIO_CHAT, HIDDEN_CHAT } from "../harness/fake-chat.ts";
import { PIXEL_PNG } from "../harness/fixtures.ts";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";

type Fixtures = Parameters<Parameters<typeof test>[2]>[0];
type App = Fixtures["app"];
type Fake = Fixtures["fake"];

const chatPages = (app: App) => app.browser.contexts().flatMap((c) => c.pages()).filter(isChat);

/** Opens the chat window from the main one (key 3). */
async function openWindow(app: App): Promise<Page> {
  await app.page.keyboard.press("3");
  await expect.poll(() => chatPages(app).length, { timeout: 20_000 }).toBe(1);
  const w = chatPages(app)[0];
  await w.setViewportSize({ width: 1000, height: 720 });
  await expect(w.getByTestId("chat")).toBeVisible({ timeout: 15_000 });
  await waitForKeyboard(w);
  return w;
}

/** Opens it and gives it access to the account's chats. */
async function connected(app: App): Promise<Page> {
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-button").click();
  await expect(w.getByTestId("chat-list")).toHaveAttribute("data-loaded", "true", { timeout: 15_000 });
  return w;
}

const chatRow = (w: Page, id: string) => w.locator(`[data-testid=chat-row][data-chat-id="${id}"]`);
const bubble = (w: Page, text: string) => w.getByTestId("chat-message").filter({ hasText: text });

async function open(w: Page, id: string) {
  await chatRow(w, id).click();
  await expect(w.getByTestId("chat-thread")).toHaveAttribute("data-chat-id", id);
  await expect(w.getByTestId("chat-messages")).toHaveAttribute("data-loaded", "true");
}

const chatRequests = (fake: Fake, since: number) => fake.requestsSince(since).filter((r) => /\/chats|\/users/.test(r.path));

test("connecting asks for the chat permission once; then chats are listed, latest first", async ({ inbox: page, app, fake }, testInfo) => {
  const w = await openWindow(app);
  await expect(w.getByTestId("chat-connect")).toBeVisible();
  await snap(w, testInfo, "chat-connect");
  expect(chatRequests(fake, 0)).toEqual([]);
  await w.getByTestId("chat-connect-button").click();

  await expect(w.getByTestId("chat-row")).toHaveCount(4, { timeout: 15_000 });
  expect(fake.state.authorizations.at(-1)!.scope.split(" ")).toEqual(expect.arrayContaining(["Mail.ReadWrite", "Chat.ReadWrite", "User.ReadBasic.All"]));
  const rows = w.getByTestId("chat-row");
  await expect(rows.nth(0)).toContainText("Sam Carter");
  await expect(rows.nth(0)).toContainText("Can you look before lunch? 🙂");
  await expect(rows.nth(0)).toHaveAttribute("data-unread", "true");
  await expect(rows.nth(1)).toContainText("Launch crew");
  await expect(rows.nth(1)).toContainText("Priya: ");
  await expect(rows.nth(1)).toHaveAttribute("data-unread", "false");
  // No name: called after who's in it. A hidden chat isn't shown.
  await expect(chatRow(w, TRIO_CHAT)).toContainText("Sam, Jo");
  await expect(chatRow(w, TRIO_CHAT)).toContainText("You: Lunch on Friday?");
  await expect(rows.nth(3)).toContainText("Weekly sync");
  await expect(chatRow(w, HIDDEN_CHAT)).toHaveCount(0);

  // Asked for again, it's the same window, and it stays connected when reopened.
  await page.getByTestId("rail-chat").click();
  await page.waitForTimeout(500);
  expect(chatPages(app)).toHaveLength(1);
  await w.keyboard.press("Control+w").catch(() => {});
  await expect.poll(() => chatPages(app).length).toBe(0);
  expect(app.proc.exitCode).toBeNull();
  const again = await openWindow(app);
  await expect(again.getByTestId("chat-row")).toHaveCount(4);
});

test("opening a chat with the keyboard shows it and marks it read; older messages load on the way up", async ({ inbox: _, app, fake }, testInfo) => {
  const w = await connected(app);
  await w.keyboard.press("j");
  await w.keyboard.press("k");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-title")).toHaveText("Sam Carter");
  await expect(w.getByTestId("chat-input")).toBeFocused();
  await expect(bubble(w, "Can you look before lunch?")).toBeInViewport({ ratio: 1 });
  await expect(w.getByTestId("chat-input")).toBeInViewport({ ratio: 1 });
  await expect(bubble(w, "came in under budget").getByTestId("chat-reaction")).toHaveText("👍 1");
  await expect(bubble(w, "came in under budget")).toHaveAttribute("data-mine", "true");
  await expect(bubble(w, "signage quote").locator("strong")).toHaveText("signage quote");
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("data-unread", "false");
  await expect.poll(() => fake.requestsSince().some((r) => r.path.endsWith("/markChatReadForUser") && r.status === 204)).toBe(true);
  await snap(w, testInfo, "chat-thread");

  await bubble(w, "The latest plan").getByTestId("chat-attachment").click();
  await expect.poll(() => readFile(join(app.dataDir, "opened.txt"), "utf8").catch(() => "")).toContain("https://contoso.sharepoint.com/Launch%20plan.docx");

  await expect(w.getByTestId("chat-body").filter({ hasText: /^History 1$/ })).toHaveCount(0);
  await w.getByTestId("chat-messages").evaluate((el) => (el.scrollTop = -el.scrollHeight));
  await expect(w.getByTestId("chat-body").filter({ hasText: /^History 1$/ })).toHaveCount(1);
  await expect(w.getByTestId("chat-older")).toHaveCount(0);
  await expect(w.getByTestId("chat-body")).toHaveCount(64);
  await expect(w.getByTestId("chat-title")).toBeInViewport({ ratio: 1 });
});

test("nothing is fetched on a timer; Ctrl+R brings what's new", async ({ inbox: _, app, fake }) => {
  const w = await connected(app);
  await open(w, SAM_CHAT);
  await waitForQuiet(fake);
  const before = fake.state.requests.length;
  fake.chats.receive(SAM_CHAT, "<p>Are you there?</p>");
  fake.chats.receive(TRIO_CHAT, "<p>Friday works</p>", "Jo O'Brien");
  await w.waitForTimeout(5000);
  expect(chatRequests(fake, before)).toEqual([]);

  await w.getByTestId("chat-input").press("Escape");
  await w.keyboard.press("Control+r");
  await expect(bubble(w, "Are you there?")).toBeInViewport();
  await expect(w.getByTestId("chat-row").first()).toHaveAttribute("data-chat-id", TRIO_CHAT);
  await expect(chatRow(w, TRIO_CHAT)).toHaveAttribute("data-unread", "true");
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("data-unread", "false"); // it's on screen
});

test("sending: links, lines and quick messages arrive in order", async ({ inbox: _, app, fake }) => {
  const w = await connected(app);
  await open(w, SAM_CHAT);
  const input = w.getByTestId("chat-input");
  await input.fill("See https://example.com/a?b=1&c=2");
  await input.press("Shift+Enter");
  await input.pressSequentially("<b>not bold</b>");
  await input.press("Enter");
  await expect(input).toHaveValue("");
  await input.fill("Second");
  await input.press("Enter");
  await expect(w.locator("[data-testid=chat-message][data-state=sending]")).toHaveCount(0);
  await expect(bubble(w, "Second")).toHaveCount(1);
  expect(fake.chats.messages(SAM_CHAT).slice(-2).map((m) => m.body.content)).toEqual([
    '<p>See <a href="https://example.com/a?b=1&amp;c=2">https://example.com/a?b=1&amp;c=2</a><br>&lt;b&gt;not bold&lt;/b&gt;</p>',
    "<p>Second</p>",
  ]);
  await expect(chatRow(w, SAM_CHAT)).toContainText("You: Second");
});

test("a message that fails stays, and can be sent again or discarded", async ({ inbox: _, app, fake }) => {
  const w = await connected(app);
  await open(w, SAM_CHAT);
  await waitForQuiet(fake);
  const had = fake.chats.messages(SAM_CHAT).length;
  await fake.control("config", { failWrites: 400 });
  const input = w.getByTestId("chat-input");
  await input.fill("Try me");
  await input.press("Enter");
  await expect(bubble(w, "Try me")).toHaveAttribute("data-state", "failed");
  await expect(w.getByTestId("chat-toast")).toContainText("Not sent");
  await input.fill("Forget me");
  await input.press("Enter");
  await expect(bubble(w, "Forget me")).toHaveAttribute("data-state", "failed");

  await fake.control("config", { failWrites: 0 });
  await bubble(w, "Forget me").getByTestId("chat-discard").click();
  await bubble(w, "Try me").getByTestId("chat-retry").click();
  await expect(bubble(w, "Try me")).toHaveAttribute("data-state", "sent");
  await expect(bubble(w, "Forget me")).toHaveCount(0);
  expect(fake.chats.messages(SAM_CHAT).slice(had).map((m) => m.body.content)).toEqual(["<p>Try me</p>"]);
});

test("quote, react, edit, delete and undo with keys", async ({ inbox: _, app, fake }, testInfo) => {
  const w = await connected(app);
  await open(w, SAM_CHAT);
  const input = w.getByTestId("chat-input");
  await w.getByTestId("chat-title").click();

  // The last message is the one keys act on.
  await w.keyboard.press("+");
  await expect(w.getByTestId("chat-reactions-picker")).toBeVisible();
  await w.keyboard.press("2");
  const asked = bubble(w, "Can you look before lunch?");
  await expect(asked.getByTestId("chat-reaction")).toHaveText("❤️ 1");
  await expect.poll(() => fake.chats.messages(SAM_CHAT).at(-1)!.reactions.map((r: any) => r.reactionType)).toEqual(["❤️"]);
  await asked.getByTestId("chat-reaction").click();
  await expect(asked.getByTestId("chat-reaction")).toHaveCount(0);
  await expect.poll(() => fake.chats.messages(SAM_CHAT).at(-1)!.reactions).toEqual([]);

  // Up one, to quote it.
  await w.keyboard.press("K");
  await w.keyboard.press("K");
  await expect(bubble(w, "The latest plan")).toHaveAttribute("data-selected", "true");
  await w.keyboard.press("q");
  await expect(w.getByTestId("chat-quoting")).toContainText("The latest plan is here");
  await input.pressSequentially("Reading it");
  await input.press("Enter");
  const mine = bubble(w, "Reading it");
  await expect(mine).toHaveAttribute("data-state", "sent");
  await expect(mine.getByTestId("chat-quote")).toContainText("The latest plan is here");
  await snap(w, testInfo, "chat-quote");
  await mine.getByTestId("chat-quote").click();
  await expect(bubble(w, "Nice. The latest plan").and(w.locator("[data-mine=false]"))).toHaveAttribute("data-selected", "true");
  // Only the messages scroll: the rest of the window stays put.
  await expect(input).toBeInViewport({ ratio: 1 });
  await expect(w.getByTestId("chat-filter")).toBeInViewport({ ratio: 1 });

  // Edit: the quoting one can't be edited here without losing its quote, a plain one can.
  await input.fill("Lookng good");
  await input.press("Enter");
  await expect(bubble(w, "Lookng good")).toHaveAttribute("data-state", "sent");
  await input.press("ArrowUp");
  await expect(w.getByTestId("chat-editing")).toBeVisible();
  await expect(input).toHaveValue("Lookng good");
  await input.fill("Looking good");
  await input.press("Enter");
  await expect(bubble(w, "Looking good").getByTestId("chat-edited")).toBeVisible();
  await expect.poll(() => fake.chats.messages(SAM_CHAT).at(-1)!.body.content).toBe("<p>Looking good</p>");

  await input.press("Escape");
  await w.keyboard.press("Escape");
  await w.keyboard.press("#");
  await expect(bubble(w, "Looking good")).toHaveCount(0);
  await expect(bubble(w, "Message deleted")).toHaveCount(1);
  await expect.poll(() => !!fake.chats.messages(SAM_CHAT).at(-1)!.deletedDateTime).toBe(true);
  await expect(w.getByTestId("chat-undo")).toBeVisible();
  await w.keyboard.press("z");
  await expect(bubble(w, "Looking good")).toHaveCount(1);
  await expect.poll(() => fake.chats.messages(SAM_CHAT).at(-1)!.deletedDateTime).toBeNull();
});

test("group chats: events, mentions, and pictures; nothing in a message runs or loads by itself", async ({ inbox: _, app, fake }, testInfo) => {
  const w = await connected(app);
  const before = fake.state.requests.length;
  await open(w, LAUNCH_CHAT);
  await expect(w.getByTestId("chat-event")).toHaveText("Sam Carter added Kim Lind");
  await expect(bubble(w, "Formatted safely").locator("em")).toHaveText("safely");
  await expect(bubble(w, "Formatted safely").locator("iframe, script, [style], [onclick]")).toHaveCount(0);
  expect(await w.evaluate(() => (window as any).pwned)).toBeUndefined();

  // Teams' own pictures load with the account's token; one from the web waits to be asked.
  await expect(bubble(w, "New banner").locator("img")).toHaveAttribute("src", /^data:image\/png;base64,/);
  await waitForQuiet(fake);
  expect(fake.requestsSince(before).filter((r) => r.path.startsWith("/img/"))).toEqual([]);
  await bubble(w, "And the old one").getByTestId("chat-load-picture").click();
  await expect(bubble(w, "And the old one").locator("img")).toHaveAttribute("src", /^data:image\/png;base64,/);
  await snap(w, testInfo, "chat-group");

  const input = w.getByTestId("chat-input");
  await input.click();
  await input.pressSequentially("Sure @pri");
  await expect(w.getByTestId("chat-mentions")).toContainText("Priya Nair");
  await input.press("Enter");
  await expect(input).toHaveValue("Sure @Priya Nair ");
  await input.pressSequentially("approved");
  await input.press("Enter");
  await expect(bubble(w, "approved")).toHaveAttribute("data-state", "sent");
  const sent = fake.chats.messages(LAUNCH_CHAT).at(-1)!;
  expect(sent.body.content).toBe('<p>Sure <at id="0">Priya Nair</at> approved</p>');
  expect(sent.mentions[0].mentioned.user.displayName).toBe("Priya Nair");
});

test("a pasted picture is sent with the message", async ({ inbox: _, app, fake }) => {
  const w = await connected(app);
  await open(w, SAM_CHAT);
  await w.getByTestId("chat-input").evaluate((el, b64) => {
    const data = new DataTransfer();
    data.items.add(new File([Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))], "shot.png", { type: "image/png" }));
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  }, PIXEL_PNG);
  await expect(w.getByTestId("chat-picture")).toHaveCount(1);
  await w.getByTestId("chat-input").fill("Screenshot");
  await w.getByTestId("chat-input").press("Enter");
  await expect(bubble(w, "Screenshot")).toHaveAttribute("data-state", "sent");
  await expect(bubble(w, "Screenshot").locator("img")).toHaveAttribute("src", /^data:image\/png;base64,/);
  expect([...fake.chats.images.values()].at(-1)!.toString("base64")).toBe(PIXEL_PNG);
});

test("new chats: an existing one-on-one opens, a group gets its name", async ({ inbox: _, app, fake }, testInfo) => {
  const w = await connected(app);
  const add = async (text: string) => {
    await w.getByTestId("chat-new-input").fill(text);
    await expect(w.getByTestId("chat-new-result")).toHaveCount(1);
    await w.keyboard.press("Enter");
  };
  await w.keyboard.press("c");
  await expect(w.getByTestId("chat-new-input")).toBeFocused();
  await w.keyboard.press("Escape");
  await expect(w.getByTestId("chat-new-dialog")).toHaveCount(0);
  await w.keyboard.press("c");
  await add("sam");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-title")).toHaveText("Sam Carter");
  await expect(w.getByTestId("chat-row")).toHaveCount(4);
  await expect(chatRow(w, SAM_CHAT)).toContainText("Can you look before lunch?");

  await w.getByTestId("chat-new").click();
  await add("jo o'b"); // an apostrophe has to be escaped in the filter
  await add("kim"); // a guest, who Graph wants added as one
  await w.getByTestId("chat-new-topic").fill("Banner trio");
  await snap(w, testInfo, "chat-new");
  await w.getByTestId("chat-new-start").click();
  await expect(w.getByTestId("chat-title")).toHaveText("Banner trio");
  await expect(w.getByTestId("chat-row").first()).toContainText("Banner trio");
  await w.getByTestId("chat-input").fill("Hello both");
  await w.getByTestId("chat-input").press("Enter");
  await expect(bubble(w, "Hello both")).toHaveAttribute("data-state", "sent");
  const made = [...fake.chats.chats.values()].find((c) => c.topic === "Banner trio")!;
  expect(made.members.map((m) => m.name)).toContain(JO.name);
  expect(made.messages).toHaveLength(1);
});

test("finding a chat, and loading older ones", async ({ inbox: _, app, fake }) => {
  fake.chats.fill(30);
  const w = await connected(app);
  // Graph gives 25 at a time with members, and the hidden one takes a place among them.
  await expect(w.getByTestId("chat-row")).toHaveCount(24);
  await w.getByTestId("chat-more").click();
  await expect(w.getByTestId("chat-row")).toHaveCount(34);
  await expect(w.getByTestId("chat-more")).toHaveCount(0);

  await w.keyboard.press("/");
  await w.keyboard.type("weekly");
  await expect(w.getByTestId("chat-row")).toHaveCount(1);
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-title")).toHaveText("Weekly sync");
});

test("a refused permission says an administrator may have to approve it", async ({ inbox: _, app, fake }) => {
  fake.state.config.denyScopes = ["Chat.ReadWrite"];
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-button").click();
  await expect(w.getByTestId("chat-connect-error")).toBeVisible({ timeout: 15_000 });
  await expect(w.getByTestId("chat-connect")).toContainText("administrator");

  // Approved since: the same button connects.
  fake.state.config.denyScopes = [];
  await w.getByTestId("chat-connect-button").click();
  await expect(w.getByTestId("chat-row")).toHaveCount(4, { timeout: 15_000 });
});

test("a personal account is told Teams needs a work one, without a trip to the browser", async ({ inbox: _, app, fake }) => {
  fake.state.config.personal = true;
  const asked = fake.state.authorizations.length;
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-button").click();
  await expect(w.getByTestId("chat-connect-error")).toContainText("needs a work or school account");
  expect(fake.state.authorizations).toHaveLength(asked);
});

test("the ? overlay lists the chat keys, and a failed load can be tried again", async ({ inbox: _, app, fake }, testInfo) => {
  const w = await connected(app);
  await w.keyboard.press("?");
  await expect(w.getByTestId("chat-help")).toContainText("Reply with a quote");
  await snap(w, testInfo, "chat-help");
  await w.keyboard.press("Escape");
  await expect(w.getByTestId("chat-help")).toHaveCount(0);

  for (const k of fake.state.tokenScopes.keys()) fake.state.tokenScopes.set(k, []);
  await w.keyboard.press("Control+r");
  await expect(w.getByTestId("chat-error")).toBeVisible();
  await expect(w.getByTestId("chat-row")).toHaveCount(4); // what was there stays
  for (const k of fake.state.tokenScopes.keys()) fake.state.tokenScopes.set(k, ["chat.readwrite", "user.readbasic.all"]);
  await w.getByTestId("chat-error-retry").click();
  await expect(w.getByTestId("chat-error")).toHaveCount(0);
});

test.describe("with two accounts", () => {
  test.use({ secondAccount: true });

  test("each account connects by itself, and switching shows its own chats", async ({ inbox: page, app, pair }) => {
    pair.signInAs("b");
    await openSettings(page, "accounts");
    await page.getByTestId("account-add").click();
    await expect(page.locator('[data-testid=account-row][data-email="boris@work.example"]')).toBeVisible({ timeout: 15_000 });
    await page.keyboard.press("Escape");
    pair.second.chats.receive(SAM_CHAT, "<p>Only at work</p>");
    pair.signInAs("a");
    const w = await connected(app);
    await expect(chatRow(w, SAM_CHAT)).toContainText("before lunch");
    await w.getByTestId("chat-account").selectOption({ label: "boris@work.example" });
    await expect(w.getByTestId("chat-connect")).toBeVisible();
    pair.signInAs("b");
    await w.getByTestId("chat-connect-button").click();
    await expect(chatRow(w, SAM_CHAT)).toContainText("Only at work", { timeout: 15_000 });
  });
});
