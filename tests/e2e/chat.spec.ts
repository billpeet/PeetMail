// Teams chat (experimental), in its own window: docs/CHAT.md. The fake Teams is
// tests/harness/fake-chat.ts.
import { test, expect, muteChatNotifications, openSettings, snap, waitForQuiet, toasts } from "./fixtures";
import { bubble, chatPages, chatRequests, chatRow, closeWindow, connected, hold, open, openWindow } from "./chatWindow";
import { JO, LAUNCH_CHAT, SAM_CHAT, TRIO_CHAT, HIDDEN_CHAT } from "../harness/fake-chat.ts";
import { PIXEL_PNG } from "../harness/fixtures.ts";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";

test("connecting asks for the chat permission once; then chats are listed, latest first", async ({ inbox: page, app, fake }, testInfo) => {
  const w = await openWindow(app);
  await expect(w.getByTestId("chat-connect")).toBeVisible();
  await snap(w, testInfo, "chat-connect");
  expect(chatRequests(fake, 0)).toEqual([]);
  await w.getByTestId("chat-connect-button").click();

  await expect(w.getByTestId("chat-row")).toHaveCount(3, { timeout: 15_000 });
  expect(fake.state.authorizations.at(-1)!.scope.split(" ")).toEqual(expect.arrayContaining(["Mail.ReadWrite", "Chat.ReadWrite", "User.ReadBasic.All"]));
  const rows = w.getByTestId("chat-row");
  await expect(rows.nth(0)).toContainText("Sam Carter");
  await expect(rows.nth(0)).toContainText("Can you look before lunch? 🙂");
  await expect(rows.nth(0)).toHaveAttribute("data-unread", "true");
  await expect(rows.nth(1)).toContainText("Launch crew");
  await expect(rows.nth(1)).toContainText("Priya: ");
  await expect(rows.nth(1)).toHaveAttribute("data-unread", "false");
  await expect(rows.nth(2)).toContainText("Weekly sync");
  await expect(w.getByTestId("chat-unread-count")).toHaveText("1");
  // Everyone has a colour. Sam alone, two of the launch crew, and the meeting.
  const colours = await w.getByTestId("chat-avatar").locator("> span").evaluateAll((els) => els.map((el) => getComputedStyle(el).backgroundColor));
  expect(colours).toHaveLength(4);
  expect(colours).not.toContain("rgba(0, 0, 0, 0)");
  await snap(w, testInfo, "chat-inbox");

  // Read and answered last by me: nothing waiting there, so it starts in Done.
  await w.keyboard.press("Tab");
  await expect(rows).toHaveCount(1);
  // No name: called after who's in it. A hidden chat isn't shown.
  await expect(chatRow(w, TRIO_CHAT)).toContainText("Sam, Jo");
  await expect(chatRow(w, TRIO_CHAT)).toContainText("You: Lunch on Friday?");
  await expect(chatRow(w, HIDDEN_CHAT)).toHaveCount(0);

  // Asked for again, it's the same window, and it stays connected when reopened.
  await page.getByTestId("rail-chat").click();
  await page.waitForTimeout(500);
  expect(chatPages(app)).toHaveLength(1);
  await closeWindow(w, app);
  expect(app.proc.exitCode).toBeNull();
  const again = await openWindow(app);
  await expect(again.getByTestId("chat-row")).toHaveCount(3);
});

test("opening a chat with the keyboard shows it and marks it read; older messages load on the way up", async ({ inbox: _, app, fake }, testInfo) => {
  const w = await connected(app);
  await w.keyboard.press("j");
  await w.keyboard.press("k");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-title")).toHaveText("Sam Carter");
  await expect(w.getByTestId("chat-input")).not.toBeFocused();
  await w.keyboard.press("Enter");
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

test("a reopened window shows chats and messages from disk, before Teams answers", async ({ inbox: _, app, fake }) => {
  let w = await connected(app);
  await waitForQuiet(fake); // the inbox's messages are fetched ahead of being opened
  await closeWindow(w, app);
  fake.chats.receive(LAUNCH_CHAT, "<p>While you were away</p>", "Priya Nair");
  const release = hold(fake);
  const before = fake.state.requests.length;
  try {
    w = await openWindow(app);
    await expect(w.getByTestId("chat-row")).toHaveCount(3);
    await open(w, LAUNCH_CHAT);
    await expect(bubble(w, "can you approve it?")).toBeInViewport();
    await open(w, SAM_CHAT);
    await expect(bubble(w, "Can you look before lunch?")).toBeInViewport();
    expect(chatRequests(fake, before)).toEqual([]);
  } finally {
    release();
  }
  await expect(chatRow(w, LAUNCH_CHAT)).toContainText("While you were away");
  await open(w, LAUNCH_CHAT);
  await expect(bubble(w, "While you were away")).toBeInViewport();
});

test("only what changed is fetched, old messages edited or reacted to included", async ({ inbox: _, app, fake }) => {
  const w = await connected(app);
  await open(w, SAM_CHAT);
  await waitForQuiet(fake);
  const list = fake.chats.messages(SAM_CHAT);
  const [edited, liked] = [list.at(-4)!, list.at(-2)!];
  expect(edited.body.content).toContain("signage quote");
  fake.chats.change(SAM_CHAT, edited.id, (m) => Object.assign(m, { body: { contentType: "html", content: "<p>Did the poster quote come back?</p>" }, lastEditedDateTime: new Date().toISOString() }));
  fake.chats.react(SAM_CHAT, liked.id, "😆", JO);
  fake.chats.receive(SAM_CHAT, "<p>One more</p>");
  const before = fake.state.requests.length;
  await w.keyboard.press("Control+r");
  await expect(bubble(w, "One more")).toBeInViewport();
  await expect(bubble(w, "poster quote").getByTestId("chat-edited")).toBeVisible();
  await expect(bubble(w, "The latest plan").getByTestId("chat-reaction")).toHaveText("😆 1");
  await waitForQuiet(fake);
  const asked = fake.requestsSince(before).filter((r) => decodeURIComponent(r.path).endsWith(`${SAM_CHAT}/messages`));
  expect(asked.length).toBeGreaterThan(0);
  for (const r of asked) expect(new URLSearchParams(r.query).get("$filter")).toMatch(/^lastModifiedDateTime gt /);
});

test("e puts a chat in Done until somebody writes in it", async ({ inbox: _, app, fake }, testInfo) => {
  let w = await connected(app);
  await waitForQuiet(fake);
  const readAt = () => fake.chats.chats.get(SAM_CHAT)!.readAt;
  const unreadAt = readAt();
  await w.keyboard.press("e");
  await expect(chatRow(w, SAM_CHAT)).toHaveCount(0);
  await expect(chatRow(w, LAUNCH_CHAT)).toHaveAttribute("aria-selected", "true");
  await expect.poll(readAt).not.toBe(unreadAt);
  await w.keyboard.press("z");
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("aria-selected", "true");
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("data-unread", "true");

  await w.keyboard.press("e");
  await w.keyboard.press("g");
  await w.keyboard.press("e");
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("data-done", "true");
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("data-unread", "false");
  await snap(w, testInfo, "chat-done");
  await waitForQuiet(fake);
  await closeWindow(w, app);

  // It's still done next time, and answering from the phone doesn't undo that.
  fake.chats.receive(SAM_CHAT, "<p>Answered on the phone</p>", fake.chats.me.name);
  w = await openWindow(app);
  // Its keys work once it knows the accounts.
  await expect(w.getByTestId("chat-list")).toHaveAttribute("data-loaded", "true");
  await w.keyboard.press("Tab");
  await expect(chatRow(w, SAM_CHAT)).toContainText("You: Answered on the phone");
  await w.keyboard.press("Tab");
  await expect(w.getByTestId("chat-row")).toHaveCount(2);
  fake.chats.receive(SAM_CHAT, "<p>Thanks!</p>");
  await w.keyboard.press("Control+r");
  await expect(w.getByTestId("chat-row").first()).toHaveAttribute("data-chat-id", SAM_CHAT);

  // From Done, e brings one back.
  await w.keyboard.press("Tab");
  await expect(chatRow(w, TRIO_CHAT)).toHaveAttribute("aria-selected", "true");
  await w.keyboard.press("e");
  await expect(w.getByTestId("chat-list-empty")).toBeVisible();
  await w.keyboard.press("Tab");
  await expect(chatRow(w, TRIO_CHAT)).toBeVisible();
});

test("working through the inbox: e opens the next, Ctrl+Enter answers and finishes, u and Esc leave one for later", async ({ inbox: _, app, fake }, testInfo) => {
  const w = await connected(app);
  await waitForQuiet(fake);
  const title = w.getByTestId("chat-title");
  await w.keyboard.press("Enter");
  await expect(title).toHaveText("Sam Carter");
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("data-unread", "false");
  await w.keyboard.press("u");
  await expect(title).toHaveCount(0);
  await expect(chatRow(w, SAM_CHAT)).toHaveAttribute("data-unread", "true");
  await expect.poll(() => fake.requestsSince().some((r) => r.path.endsWith("/markChatUnreadForUser") && r.status === 204)).toBe(true);

  await w.keyboard.press("Enter");
  await w.keyboard.press("Enter");
  await w.keyboard.type("On it");
  await w.keyboard.press("Control+Enter");
  await expect(title).toHaveText("Launch crew");
  await expect(chatRow(w, SAM_CHAT)).toHaveCount(0);
  await expect.poll(() => fake.chats.messages(SAM_CHAT).at(-1)!.body.content).toBe("<p>On it</p>");
  await w.keyboard.press("e");
  await expect(title).toHaveText("Weekly sync");
  await w.keyboard.press("Escape");
  await expect(title).toHaveCount(0);
  await w.keyboard.press("e");
  await expect(w.getByTestId("chat-list-empty")).toContainText("All caught up");
  await snap(w, testInfo, "chat-caught-up");
});

test("what you're writing, and what hasn't been sent, survive closing the window", async ({ inbox: _, app, fake }) => {
  let w = await connected(app);
  await waitForQuiet(fake);
  await open(w, LAUNCH_CHAT);
  await w.getByTestId("chat-input").fill("Half a thou");
  await closeWindow(w, app);

  w = await openWindow(app);
  await expect(chatRow(w, LAUNCH_CHAT)).toContainText("Draft");
  await open(w, LAUNCH_CHAT);
  await expect(w.getByTestId("chat-input")).toHaveValue("Half a thou");

  // One Teams refused waits here to be tried again.
  await waitForQuiet(fake);
  await fake.control("config", { failWrites: 400 });
  await w.getByTestId("chat-input").fill("Refused");
  await w.getByTestId("chat-input").press("Enter");
  await expect(bubble(w, "Refused")).toHaveAttribute("data-state", "failed");
  await closeWindow(w, app);
  await fake.control("config", { failWrites: 0 });
  w = await openWindow(app);
  await expect(chatRow(w, LAUNCH_CHAT)).toContainText("Not sent");
  await open(w, LAUNCH_CHAT);
  await expect(w.getByTestId("chat-input")).toHaveValue("");
  await expect(bubble(w, "Refused").getByTestId("chat-send-error")).toContainText("Write failed (test)");
  await bubble(w, "Refused").getByTestId("chat-retry").click();
  await expect(bubble(w, "Refused")).toHaveAttribute("data-state", "sent");
  await expect(chatRow(w, LAUNCH_CHAT)).not.toContainText("Not sent");

  // One still going out goes without the window.
  await waitForQuiet(fake);
  const release = hold(fake);
  try {
    await w.getByTestId("chat-input").fill("Slow one");
    await w.getByTestId("chat-input").press("Enter");
    await expect(bubble(w, "Slow one")).toHaveAttribute("data-state", "sending");
    await closeWindow(w, app);
  } finally {
    release();
  }
  await expect.poll(() => fake.chats.messages(LAUNCH_CHAT).at(-1)!.body.content).toBe("<p>Slow one</p>");
  w = await openWindow(app);
  await open(w, LAUNCH_CHAT);
  await expect(bubble(w, "Slow one")).toHaveCount(1);
  await expect(bubble(w, "Slow one")).toHaveAttribute("data-state", "sent");
});

test("Ctrl+K goes to a chat, a person or a command, from the message box too", async ({ inbox: _, app }, testInfo) => {
  const w = await connected(app);
  const box = w.getByTestId("chat-jump-input");
  const items = w.getByTestId("chat-jump-item");
  await w.keyboard.press("Control+k");
  await expect(box).toBeFocused();
  await expect(items.first()).toContainText("Sam Carter");
  await w.keyboard.type("launch");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-title")).toHaveText("Launch crew");
  await expect(w.getByTestId("chat-input")).toBeFocused();

  // Someone there's no chat with yet, below the group they're in.
  await w.keyboard.press("Control+k");
  await w.keyboard.type("kim");
  await expect(items.and(w.locator("[data-kind=person]"))).toContainText("Kim Lind");
  await snap(w, testInfo, "chat-jump");
  await w.keyboard.press("ArrowDown");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-title")).toHaveText("Kim Lind");
  await expect(w.getByTestId("chat-jump")).toHaveCount(0);

  await w.keyboard.press("Control+k");
  await w.keyboard.type("go to done");
  await expect(items).toHaveCount(1);
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-view-done")).toHaveAttribute("aria-selected", "true");
  await w.keyboard.press("Control+k");
  await w.keyboard.press("Escape");
  await expect(w.getByTestId("chat-jump")).toHaveCount(0);
});

test("a new chat is ready to write in before its messages load, and doesn't take the cursor back later", async ({ inbox: _, app, fake }) => {
  const w = await connected(app);
  await waitForQuiet(fake);
  const release = hold(fake, /messages/);
  await w.keyboard.press("Control+k");
  await w.keyboard.type("kim");
  await expect(w.locator("[data-testid=chat-jump-item][data-kind=person]")).toContainText("Kim Lind");
  await w.keyboard.press("ArrowDown");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-title")).toHaveText("Kim Lind");
  await expect(w.getByTestId("chat-input")).toBeFocused();

  await w.keyboard.press("Control+k");
  await w.keyboard.type("go to ");
  release();
  await waitForQuiet(fake);
  await w.keyboard.type("done");
  await expect(w.getByTestId("chat-jump-input")).toHaveValue("go to done");
  await expect(w.getByTestId("chat-input")).toHaveValue("");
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
  await expect(w.getByTestId("chat-search")).toBeInViewport({ ratio: 1 });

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
  await expect(bubble(w, "Formatted safely").getByTestId("chat-body").locator("iframe, script, [style], [onclick]")).toHaveCount(0);
  expect(await w.evaluate(() => (window as any).pwned)).toBeUndefined();

  // My name stands out from the others.
  const me = bubble(w, "can you approve it?").locator("at[data-me]");
  await expect(me).toHaveText(fake.chats.me.name);
  expect(await me.evaluate((el) => getComputedStyle(el).backgroundColor)).not.toBe("rgba(0, 0, 0, 0)");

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
  await expect(bubble(w, "approved").locator("at")).toHaveText("Priya Nair");
  await expect(bubble(w, "approved").locator("at[data-me]")).toHaveCount(0);
  const sent = fake.chats.messages(LAUNCH_CHAT).at(-1)!;
  expect(sent.body.content).toBe('<p>Sure <at id="0">Priya Nair</at> approved</p>');
  expect(sent.mentions[0].mentioned.user.displayName).toBe("Priya Nair");
});

test("pictures stay put: a refresh doesn't rebuild them, coming back shows them at once, and their space is kept while they load", async ({ inbox: _, app, fake }) => {
  const shot = fake.chats.messages(LAUNCH_CHAT).find((m) => m.body.content.includes("New banner"))!;
  shot.body.content = shot.body.content.replace('width="1" height="1"', 'width="300.5" height="200"');
  const w = await connected(app);
  await waitForQuiet(fake);
  const img = bubble(w, "New banner").locator("img");
  const release = hold(fake);
  try {
    await open(w, LAUNCH_CHAT);
    await expect(img).not.toHaveAttribute("src");
    const box = (await img.boundingBox())!;
    expect([Math.round(box.width), Math.round(box.height)]).toEqual([301, 200]);
  } finally {
    release();
  }
  await expect(img).toHaveAttribute("src", /^data:/);
  await waitForQuiet(fake);

  // The same element, not a new one that has to load again.
  await img.evaluate((el) => ((el as any).kept = true));
  fake.chats.receive(LAUNCH_CHAT, "<p>Looks good</p>");
  await w.keyboard.press("Control+r");
  await expect(bubble(w, "Looks good")).toBeVisible();
  await waitForQuiet(fake);
  expect(await img.evaluate((el) => (el as any).kept)).toBe(true);

  // Each picture as it's first put on the page, before anything is painted.
  await w.evaluate(() => {
    const seen: boolean[] = ((window as any).seen = []);
    new MutationObserver((list) => {
      for (const n of list.flatMap((r) => [...r.addedNodes])) if (n instanceof HTMLElement) for (const i of n.querySelectorAll("img[data-hosted]")) seen.push(i.hasAttribute("src"));
    }).observe(document.body, { childList: true, subtree: true });
  });
  await open(w, SAM_CHAT);
  await open(w, LAUNCH_CHAT);
  await expect(img).toHaveAttribute("src", /^data:/);
  await waitForQuiet(fake);
  const seen = await w.evaluate(() => (window as any).seen as boolean[]);
  expect(seen.length).toBeGreaterThan(0);
  expect(seen).not.toContain(false);
});

test("h snoozes a chat until its time, or until somebody writes in it", async ({ inbox: _, app, fake }, testInfo) => {
  let w = await connected(app);
  await waitForQuiet(fake);
  await w.keyboard.press("j");
  await w.keyboard.press("h");
  await expect(w.getByTestId("snooze-target")).toHaveText("Launch crew");
  await snap(w, testInfo, "chat-snooze");
  await w.locator("[data-testid=snooze-preset][data-id=tomorrow]").click();
  await expect(chatRow(w, LAUNCH_CHAT)).toHaveCount(0);
  await expect(w.getByTestId("chat-toast")).toContainText("Snoozed until tomorrow");
  await w.keyboard.press("z");
  await expect(chatRow(w, LAUNCH_CHAT)).toHaveAttribute("aria-selected", "true");

  await w.keyboard.press("h");
  await w.locator("[data-testid=snooze-preset][data-id=tomorrow]").click();
  await expect(chatRow(w, LAUNCH_CHAT)).toHaveCount(0);
  await w.keyboard.press("Tab");
  await expect(chatRow(w, LAUNCH_CHAT).getByTestId("chat-snoozed-until")).toContainText("Until tomorrow");
  await snap(w, testInfo, "chat-snoozed");
  await closeWindow(w, app);

  // Still snoozed in a new window, then on top when it's due.
  w = await openWindow(app);
  await expect(w.getByTestId("chat-row")).toHaveCount(2);
  await waitForQuiet(fake);
  await w.clock.install();
  await w.keyboard.press("Control+r"); // the timer it had is on the real clock
  await waitForQuiet(fake);
  await w.clock.fastForward("36:00:00");
  await expect(w.getByTestId("chat-row").first()).toHaveAttribute("data-chat-id", LAUNCH_CHAT);

  // Somebody writing brings one back early.
  await w.keyboard.press("k");
  await w.keyboard.press("k");
  await w.keyboard.press("h");
  await expect(w.getByTestId("snooze-target")).toHaveText("Launch crew");
  await w.locator("[data-testid=snooze-preset][data-id=nextweek]").click();
  await expect(chatRow(w, LAUNCH_CHAT)).toHaveCount(0);
  fake.chats.receive(LAUNCH_CHAT, "<p>It's urgent</p>", "Priya Nair");
  await w.keyboard.press("Control+r");
  await expect(w.getByTestId("chat-row").first()).toHaveAttribute("data-chat-id", LAUNCH_CHAT);
});

test("a snoozed chat that's due is announced, with the window closed", async ({ inbox: page, app, fake }) => {
  const w = await connected(app);
  const id = await w.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke("chat_accounts")).then((a: any) => a[0].id);
  const snooze = (chatId: string, wakeAt: number) => page.evaluate((args) => (window as any).__TAURI_INTERNALS__.invoke("chat_snooze", args), { accountId: id, chatId, wakeAt });
  await closeWindow(w, app);
  const before = fake.state.requests.length;
  await snooze(LAUNCH_CHAT, Date.now() + 1500);
  await expect.poll(() => toasts(app)).toEqual([{ title: "Reminder: Launch crew", body: "Back in your chat inbox" }]);
  await page.waitForTimeout(1500);
  expect(await toasts(app)).toHaveLength(1);
  // It took no asking.
  expect(chatRequests(fake, before)).toEqual([]);

  await openSettings(page, "notifications");
  await muteChatNotifications(page);
  await snooze(LAUNCH_CHAT, Date.now() + 200);
  await page.waitForTimeout(2000);
  expect(await toasts(app)).toHaveLength(1);
});

test("searching finds what was said, and opens the chat there, however far back it is", async ({ inbox: _, app, fake }, testInfo) => {
  let w = await connected(app);
  await open(w, SAM_CHAT);
  await w.getByTestId("chat-messages").evaluate((el) => (el.scrollTop = -el.scrollHeight));
  await expect(w.getByTestId("chat-body")).toHaveCount(64);
  await waitForQuiet(fake);
  await closeWindow(w, app);

  w = await openWindow(app);
  await waitForQuiet(fake);
  const hits = w.locator("[data-testid=chat-jump-item][data-kind=message]");
  await w.keyboard.press("/");
  await w.keyboard.type("quote sign");
  await expect(hits).toHaveCount(1);
  await expect(hits.locator("mark")).toHaveText(["signage", "quote"]);
  await snap(w, testInfo, "chat-search");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "signage quote")).toHaveAttribute("data-selected", "true");
  await expect(w.getByTestId("chat-input")).not.toBeFocused();

  const before = fake.state.requests.length;
  await w.keyboard.press("Control+k");
  await w.keyboard.type("history 7");
  await expect(hits).toHaveCount(1);
  await w.keyboard.press("Enter");
  const old = w.getByTestId("chat-message").filter({ has: w.getByText("History 7", { exact: true }) });
  await expect(old).toHaveAttribute("data-selected", "true");
  await expect(old).toBeInViewport({ ratio: 1 });
  await waitForQuiet(fake);
  await expect(old).toBeInViewport({ ratio: 1 });
  expect(fake.requestsSince(before).filter((r) => /createdDateTime/.test(r.query))).toEqual([]);
});

test("a line shows what's new since you last looked; a long gap opens at it, and G goes to the end", async ({ inbox: _, app, fake }, testInfo) => {
  const w = await connected(app);
  await waitForQuiet(fake);
  const line = w.getByTestId("chat-new-line");
  await open(w, SAM_CHAT);
  await expect(line).toBeInViewport();
  const nextTo = await line.evaluate((el) => el.nextElementSibling?.textContent);
  expect(nextTo).toContain("Can you look before lunch?");
  await w.getByTestId("chat-input").fill("Will do");
  await w.getByTestId("chat-input").press("Enter");
  await expect(line).toHaveCount(0);

  for (let i = 1; i <= 25; i++) fake.chats.receive(LAUNCH_CHAT, `<p>Update ${i}</p>`, "Priya Nair");
  await w.getByTestId("chat-input").press("Escape");
  await w.keyboard.press("Control+r");
  await expect(chatRow(w, LAUNCH_CHAT)).toHaveAttribute("data-unread", "true");
  await waitForQuiet(fake); // fetched ahead
  await open(w, LAUNCH_CHAT);
  await expect(line).toBeInViewport();
  await expect(bubble(w, "Update 25")).not.toBeInViewport();
  await snap(w, testInfo, "chat-new-line");
  await expect(w.getByTestId("chat-latest")).toBeVisible();
  await w.keyboard.press("G");
  await expect(bubble(w, "Update 25")).toBeInViewport({ ratio: 1 });
  await expect(w.getByTestId("chat-latest")).toHaveCount(0);
  await w.keyboard.press("PageUp");
  await expect(w.getByTestId("chat-latest")).toBeVisible();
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
  await expect(w.getByTestId("chat-input")).toBeFocused();
  await expect(w.getByTestId("chat-row")).toHaveCount(3);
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
  // The old ones have nothing waiting in them.
  await expect(w.getByTestId("chat-row")).toHaveCount(3);
  await w.getByTestId("chat-view-done").click();
  await expect(w.getByTestId("chat-row")).toHaveCount(21);
  await w.getByTestId("chat-more").click();
  await expect(w.getByTestId("chat-row")).toHaveCount(31);
  await expect(w.getByTestId("chat-more")).toHaveCount(0);

  await w.keyboard.press("/");
  await w.keyboard.type("weekly");
  await expect(w.getByTestId("chat-jump-item").first()).toContainText("Weekly sync");
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-title")).toHaveText("Weekly sync");
  await expect(w.getByTestId("chat-view-inbox")).toHaveAttribute("aria-selected", "true");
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
  await expect(w.getByTestId("chat-row")).toHaveCount(3, { timeout: 15_000 });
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
  await expect(w.getByTestId("chat-help")).toContainText("Go to the latest message");
  await snap(w, testInfo, "chat-help");
  await w.keyboard.press("Escape");
  await expect(w.getByTestId("chat-help")).toHaveCount(0);

  for (const k of fake.state.tokenScopes.keys()) fake.state.tokenScopes.set(k, []);
  await w.keyboard.press("Control+r");
  await expect(w.getByTestId("chat-error")).toBeVisible();
  await expect(w.getByTestId("chat-row")).toHaveCount(3); // what was there stays
  for (const k of fake.state.tokenScopes.keys()) fake.state.tokenScopes.set(k, ["chat.readwrite", "user.readbasic.all"]);
  await w.getByTestId("chat-error-retry").click();
  await expect(w.getByTestId("chat-error")).toHaveCount(0);
});

test.describe("with two accounts", () => {
  test.use({ secondAccount: true });

  test("each account connects by itself, and a chat both are in is there twice, each its own", async ({ inbox: page, app, pair, fake }, testInfo) => {
    pair.signInAs("b");
    await openSettings(page, "accounts");
    await page.getByTestId("account-add").click();
    await expect(page.locator('[data-testid=account-row][data-email="boris@work.example"]')).toBeVisible({ timeout: 15_000 });
    await page.keyboard.press("Escape");
    pair.second.chats.receive(SAM_CHAT, "<p>Only at work</p>");
    pair.signInAs("a");
    const w = await connected(app);
    const home = w.getByTestId("chat-account").filter({ hasNotText: "boris@work.example" });
    const work = w.getByTestId("chat-account").filter({ hasText: "boris@work.example" });
    await expect(chatRow(w, SAM_CHAT)).toContainText("before lunch");
    await expect(w.getByTestId("chat-row").getByTestId("chat-account-dot"), "nothing to tell apart yet").toHaveCount(0);

    // The first account's chats stay beside the question.
    await work.click();
    await expect(w.getByTestId("chat-connect")).toBeVisible();
    await expect(chatRow(w, SAM_CHAT)).toBeVisible();
    await w.keyboard.press("Escape");
    await expect(w.getByTestId("chat-connect")).toHaveCount(0);
    await work.click();
    pair.signInAs("b");
    await w.getByTestId("chat-connect-button").click();
    await expect(chatRow(w, SAM_CHAT)).toHaveCount(2, { timeout: 15_000 });
    const [here, there] = [await home.getAttribute("data-account-id"), await work.getAttribute("data-account-id")];
    await expect(chatRow(w, SAM_CHAT, there!)).toContainText("Only at work");
    await expect(chatRow(w, SAM_CHAT, here!)).toContainText("before lunch");

    const sent = (f: typeof fake) => f.state.requests.filter((r) => r.method === "POST" && r.path.endsWith("/messages")).length;
    const before = sent(fake);
    await chatRow(w, SAM_CHAT, there!).click();
    await expect(w.getByTestId("chat-service")).toContainText("boris@work.example");
    await expect(bubble(w, "Only at work")).toBeVisible();
    await w.getByTestId("chat-input").fill("From work");
    await w.keyboard.press("Enter");
    await expect(bubble(w, "From work")).toHaveAttribute("data-state", "sent");
    expect([sent(fake) - before, sent(pair.second)]).toEqual([0, 1]);
    await snap(w, testInfo, "chat-two-teams");
    await chatRow(w, SAM_CHAT, here!).click();
    await expect(w.getByTestId("chat-messages")).not.toContainText("From work");

    await work.click();
    await expect(chatRow(w, SAM_CHAT)).toHaveCount(1);
    await home.click();
    await expect(w.getByTestId("chat-toast")).toContainText("At least one account stays visible");
    await expect(chatRow(w, SAM_CHAT)).toHaveCount(1);
  });
});
