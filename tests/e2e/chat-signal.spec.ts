// Signal in the chat window (docs/CHAT.md → Signal), with a stand-in for the program that
// talks to it.
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { test, expect, snap, toasts } from "./fixtures";
import { bubble, chatRow, closeWindow, open, openWindow, type App } from "./chatWindow";
import { FAMILY, LAST, ME, messageId, NEWCOMER, ROSA, startFakeSignal, TOM } from "../harness/fake-signal.ts";

type Signal = Awaited<ReturnType<typeof startFakeSignal>>;

const it = test.extend<{ signal: Signal }>({
  // eslint-disable-next-line no-empty-pattern
  signal: async ({}, use) => {
    const signal = await startFakeSignal();
    await use(signal);
    await signal.close();
  },
  appEnv: async ({ signal }, use) => use({ PEETMAIL_SIGNAL_ADDR: signal.addr }),
});

const account = (w: Page) => w.locator("[data-testid=chat-account][data-account-id^=signal]");
const input = (w: Page) => w.getByTestId("chat-input");
const sent = (w: Page, text: string) => expect(bubble(w, text)).toHaveAttribute("data-state", "sent");

/** Goes through the dialog, and the phone scans the code. */
async function link(w: Page, signal: Signal) {
  await w.getByTestId("chat-link-start").click();
  await signal.asked("link");
  signal.code();
  await expect(w.getByTestId("chat-link-code")).toBeVisible();
  await signal.link();
  await expect(w.getByTestId("chat-link")).toHaveCount(0);
}

async function linked(app: App, signal: Signal): Promise<Page> {
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-signal").click();
  await link(w, signal);
  await expect(chatRow(w, ROSA)).toContainText("Rosa Diaz");
  return w;
}

it("a phone is linked with a code, and its messages come along", async ({ inbox: _, app, signal }, testInfo) => {
  const w = await openWindow(app);
  await snap(w, testInfo, "signal-connect");
  await w.getByTestId("chat-connect-signal").click();
  await expect(w.getByTestId("chat-link")).toContainText("isn't approved by it");
  await snap(w, testInfo, "signal-link");
  expect(signal.runs(), "nothing starts before the user says so").toBe(0);
  await w.keyboard.press("Enter");
  await signal.asked("link");
  signal.code();
  await expect(w.getByTestId("chat-link-code").locator("path")).toHaveAttribute("d", /^M4 4h1v1h-1z/);
  await snap(w, testInfo, "signal-link-code");
  await signal.scan();
  signal.say({ type: "history", state: "waiting" });
  await expect(w.getByTestId("chat-live-detail")).toContainText("Waiting for your phone");
  await signal.history();
  await expect(w.getByTestId("chat-live-detail")).toHaveCount(0);

  await expect(w.getByTestId("chat-row")).toHaveCount(2);
  await expect(chatRow(w, ROSA)).toContainText("See you at noon");
  await expect(chatRow(w, ROSA)).toHaveAttribute("data-unread", "true");
  await expect(account(w)).toHaveText(/Signal\s*\+61400000001/);

  await open(w, FAMILY);
  await expect(w.getByTestId("chat-thread")).toContainText("Family");
  await expect(bubble(w, "Who has the keys?").first()).toContainText("Tommy");
  await expect(bubble(w, "Who has the keys?").first().getByTestId("chat-reaction")).toHaveText("👍 1");
  // Text stays text, and what's hidden stays that way until it's looked at.
  const hidden = bubble(w, "Good <b>morning</b>").locator("[data-spoiler]");
  await expect(hidden).toHaveText("spoiler");
  const ink = () => hidden.evaluate((e) => getComputedStyle(e).color);
  await w.getByTestId("chat-thread").hover({ position: { x: 5, y: 5 } });
  await expect.poll(ink).toMatch(/, 0\)$|\/ 0\)$|transparent/);
  await hidden.hover();
  await expect.poll(ink).not.toMatch(/, 0\)$|\/ 0\)$|transparent/);
  await expect(bubble(w, "does").locator("at[data-me]")).toHaveText("You");
  await expect(bubble(w, "does").getByTestId("chat-quote")).toContainText("Tommy");
  await snap(w, testInfo, "signal-group");

  await open(w, ROSA);
  await expect(bubble(w, "Are you coming on Sunday?").locator("strong")).toHaveText("coming");
  await expect(bubble(w, "And the view").locator("img").nth(1)).toHaveAttribute("src", /^data:image\/png/);
  expect(signal.of("download").map((c) => c.file.pointer).sort()).toEqual(["p", "q"]);
  // The second of two files is the one that opens.
  await bubble(w, "Buses.pdf").getByTestId("chat-attachment").nth(1).click();
  await expect.poll(() => (existsSync(join(app.dataDir, "opened.txt")) ? readFileSync(join(app.dataDir, "opened.txt"), "utf8") : "")).toContain("Buses.pdf");
  expect(signal.of("download").at(-1)).toMatchObject({ file: { pointer: "b" } });
  await snap(w, testInfo, "signal-chat");
  // Read here, so Rosa's told: once, and only about what was unread.
  await expect.poll(() => signal.of("read").map((c) => [c.from, c.at])).toEqual([[ROSA, [LAST.at]]]);

  // What's archived on the phone is done.
  await w.keyboard.press("Tab");
  await expect(w.getByTestId("chat-row")).toHaveText(/Old news/);
});

it("sending, answering, reacting, editing and deleting reach Signal once each", async ({ inbox: _, app, signal }) => {
  const w = await linked(app, signal);
  await open(w, FAMILY);
  await input(w).fill("@Tom");
  await w.getByTestId("chat-mention").click();
  await input(w).pressSequentially("ask Rosa");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "ask Rosa").locator("at")).toHaveText("Tommy");
  await sent(w, "ask Rosa");
  expect(signal.of("send")).toMatchObject([{ chat: FAMILY, text: "\u{FFFC} ask Rosa", ranges: [{ start: 0, length: 1, who: TOM }], quote: null }]);

  // Answering doesn't give away what was hidden.
  await bubble(w, "Good <b>morning</b>").hover();
  await bubble(w, "Good <b>morning</b>").getByTestId("chat-reply").click();
  await expect(w.getByTestId("chat-quoting")).toContainText("■■■■");
  await expect(w.getByTestId("chat-quoting")).not.toContainText("spoiler");
  signal.missed = 2;
  await input(w).fill("A what?");
  await w.keyboard.press("Enter");
  await sent(w, "A what?");
  expect(signal.of("send")[1].quote).toMatchObject({ from: ROSA, ranges: [{ start: 33, length: 7, style: "h" }] });
  // It got to some of them: that's said, and it isn't sent again.
  await expect(w.getByTestId("chat-event").last()).toHaveText(/The last message didn't reach 2 people in this group/);
  signal.missed = 0;

  await open(w, ROSA);
  await w.keyboard.press("q");
  await input(w).fill("Perfect");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "Perfect").getByTestId("chat-quote")).toContainText("See you at noon");
  await sent(w, "Perfect");
  expect(signal.of("send")[2]).toMatchObject({ chat: ROSA, text: "Perfect", quote: { from: ROSA, at: LAST.at, text: "See you at noon" } });

  const noon = bubble(w, "See you at noon").first();
  await noon.hover();
  await noon.getByTestId("chat-react").click();
  await w.getByTestId("chat-reaction-choice").nth(0).click();
  await expect(noon.getByTestId("chat-reaction")).toHaveText("👍 1");
  await noon.getByTestId("chat-reaction").click();
  await expect(noon.getByTestId("chat-reaction")).toHaveCount(0);
  await expect.poll(() => signal.of("react").map((c) => [c.emoji, c.remove, c.target.from, c.target.at])).toEqual([["👍", false, ROSA, LAST.at], ["👍", true, ROSA, LAST.at]]);

  await input(w).fill("Bringing cake");
  await w.keyboard.press("Enter");
  await sent(w, "Bringing cake");
  const first = signal.of("send")[3].at;
  for (const [was, is] of [["cake", "pie"], ["pie", "wine"]]) {
    await bubble(w, `Bringing ${was}`).hover();
    await bubble(w, `Bringing ${was}`).getByTestId("chat-edit").click();
    await input(w).fill(`Bringing ${is}`);
    await w.keyboard.press("Enter");
    await expect(bubble(w, `Bringing ${is}`).getByTestId("chat-edited")).toBeVisible();
  }
  // Each change names the one before it, which is how Signal's apps find the message.
  const edits = signal.of("edit");
  expect(edits.map((c) => [c.text, c.target.at])).toEqual([["Bringing pie", first], ["Bringing wine", edits[0].at]]);

  await bubble(w, "Bringing wine").hover();
  await bubble(w, "Bringing wine").getByTestId("chat-delete").click();
  await expect(w.getByTestId("chat-ask-delete")).toContainText("Signal can't bring it back");
  await w.keyboard.press("Enter");
  await expect.poll(() => signal.of("delete").map((c) => c.target.at)).toEqual([edits[1].at]);
  await expect(bubble(w, "Bringing wine")).toHaveCount(0);
  await expect(bubble(w, "Message deleted")).toBeVisible();
});

it("messages, edits and deletions show as they arrive, and what's read on the phone is read here", async ({ inbox: _, app, signal }) => {
  const w = await linked(app, signal);
  await open(w, FAMILY);
  const at = await signal.receive(FAMILY, TOM, "Found them");
  await expect(bubble(w, "Found them")).toContainText("Tommy");
  const edited = signal.time();
  await signal.tell({ type: "message", message: { chat: FAMILY, from: TOM, at: edited, edit: { at, new: { text: "Lost them again" } } } });
  await expect(bubble(w, "Lost them again").getByTestId("chat-edited")).toBeVisible();
  await signal.message(FAMILY, ROSA, { react: { from: TOM, at: edited, emoji: "😮" } });
  await expect(bubble(w, "Lost them again").getByTestId("chat-reaction")).toHaveText("😮 1");
  await signal.message(FAMILY, TOM, { delete: { from: TOM, at: edited } });
  await expect(w.locator(`[data-message-id="${messageId(TOM, at)}"]`)).toContainText("deleted");
  await signal.message(FAMILY, TOM, { group: { title: "Clan", added: [NEWCOMER] } });
  await expect(w.getByTestId("chat-event").last()).toContainText("Tommy renamed the group to Clan");
  await expect(chatRow(w, FAMILY)).toContainText("Clan");

  const last = await signal.receive(ROSA, ROSA, "Running late");
  await expect(chatRow(w, ROSA)).toHaveAttribute("data-unread", "true");
  await signal.tell({ type: "read", messages: [{ from: ROSA, at: last }], at: signal.time() });
  await expect(chatRow(w, ROSA)).toHaveAttribute("data-unread", "false");

  // Written on the phone.
  await signal.receive(ROSA, ME, "No worries");
  await expect(chatRow(w, ROSA)).toContainText("No worries");
  // Deleted there, and only there.
  await signal.tell({ type: "removed", chat: ROSA, messages: [{ from: ROSA, at: last }] });
  await open(w, ROSA);
  await expect(bubble(w, "No worries")).toBeVisible();
  await expect(bubble(w, "Running late")).toHaveCount(0);
});

it("a disappearing message goes once it's been read", async ({ inbox: _, app, signal }) => {
  const w = await linked(app, signal);
  await signal.receive(ROSA, ROSA, "This won't last", { lasts: 2, version: 3 });
  await expect(chatRow(w, ROSA)).toContainText("This won't last");
  await w.waitForTimeout(2500);
  await expect(chatRow(w, ROSA), "nobody has seen it").toContainText("This won't last");
  await open(w, ROSA);
  await expect(bubble(w, "This won't last")).toBeVisible();
  await expect(bubble(w, "This won't last")).toHaveCount(0, { timeout: 10_000 });
  await expect(chatRow(w, ROSA)).not.toContainText("This won't last");
  // What's answered there goes the same way.
  await input(w).fill("Nor will this");
  await w.keyboard.press("Enter");
  await sent(w, "Nor will this");
  expect(signal.of("send")[0].timer).toEqual({ lasts: 2, version: 3 });
  await expect(bubble(w, "Nor will this")).toHaveCount(0, { timeout: 10_000 });
});

it("when the program stops it's started again, and a message tried twice is the same one", async ({ inbox: _, app, signal }) => {
  const w = await linked(app, signal);
  await open(w, ROSA);
  signal.fail = (c) => (c.op === "send" ? "slow" : null);
  await input(w).fill("Did this get there?");
  await w.keyboard.press("Enter");
  await expect(bubble(w, "Did this get there?")).toHaveAttribute("data-state", "failed");
  await expect(bubble(w, "Did this get there?")).toContainText("didn't answer in time");
  signal.fail = null;

  signal.crash();
  await expect(w.getByTestId("chat-refresh")).toHaveAttribute("data-live", "connecting");
  await expect.poll(() => signal.runs(), { timeout: 15_000 }).toBe(2);
  await signal.asked("connect");
  await expect(w.getByTestId("chat-refresh")).toHaveAttribute("data-live", "live");
  await bubble(w, "Did this get there?").getByTestId("chat-retry").click();
  await sent(w, "Did this get there?");
  const tries = signal.calls.filter((c) => c.op === "send");
  expect(tries.length).toBe(2);
  expect(tries[1].at).toBe(tries[0].at);
  // And it still hears.
  await signal.receive(ROSA, ROSA, "It did");
  await expect(bubble(w, "It did")).toBeVisible();
});

it("a chat is read here also when nobody can be told so", async ({ inbox: _, app, signal }) => {
  const w = await linked(app, signal);
  signal.fail = (c) => (c.op === "read" ? "notYet" : null);
  await open(w, ROSA);
  await expect.poll(() => signal.calls.filter((c) => c.op === "read").length).toBe(1);
  await expect(chatRow(w, ROSA)).toHaveAttribute("data-unread", "false");
  await expect(w.getByTestId("chat-error")).toHaveCount(0);
  // They hear along with the next one.
  signal.fail = null;
  const at = await signal.receive(ROSA, ROSA, "Hello?");
  await expect.poll(() => signal.of("read").map((c) => c.at)).toEqual([[LAST.at, at]]);
});

it("a chat starts by name or number, and only a number is looked up", async ({ inbox: _, app, signal }) => {
  const w = await linked(app, signal);
  await w.keyboard.press("c");
  await w.getByTestId("chat-new-input").fill("rosa");
  await expect(w.getByTestId("chat-new-result")).toContainText("Rosa Diaz");
  await w.getByTestId("chat-new-input").fill("+61 400 000 009");
  await expect(w.getByTestId("chat-new-result")).toContainText("+61400000009");
  expect(signal.of("lookUp")).toEqual([]);
  await w.keyboard.press("Enter");
  await expect(w.getByTestId("chat-thread")).toHaveAttribute("data-chat-id", NEWCOMER);
  expect(signal.of("lookUp").map((c) => c.number)).toEqual(["+61400000009"]);
});

it("the phone lets go of it: messages stay, and linking again carries on", async ({ inbox: _, app, signal }) => {
  const w = await linked(app, signal);
  signal.say({ type: "loggedOut" });
  await expect(w.getByTestId("chat-live-problem")).toContainText("isn't linked to your phone any more");
  await expect(chatRow(w, ROSA)).toContainText("See you at noon");
  await expect.poll(() => signal.running()).toBe(0);
  await w.getByTestId("chat-reconnect").click();
  await link(w, signal);
  await expect(w.getByTestId("chat-live-problem")).toHaveCount(0);
  await expect(account(w)).toHaveCount(1);
  await open(w, ROSA);
  await expect(bubble(w, "See you at noon")).toHaveCount(1);

  await w.getByTestId("chat-unlink").click();
  await w.getByTestId("chat-unlink-forget").check();
  await expect(w.getByTestId("chat-ask-unlink")).toContainText("its Signal messages");
  await w.getByTestId("chat-ask-unlink-yes").click();
  await expect(account(w)).toHaveCount(0);
  expect(signal.of("unlink")).toHaveLength(1);
  await expect.poll(() => signal.running()).toBe(0);
});

it("closing the dialog stops the program, and one that doesn't fit isn't used", async ({ inbox: _, app, signal }) => {
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-signal").click();
  await w.getByTestId("chat-link-start").click();
  await signal.asked("link");
  await w.keyboard.press("Escape");
  await expect.poll(() => signal.running()).toBe(0);
  signal.protocol = 99;
  await w.getByTestId("chat-connect-signal").click();
  await w.getByTestId("chat-link-start").click();
  await expect(w.getByTestId("chat-link-error")).toContainText("don't match");
});

it("once the phone has said yes, closing the dialog doesn't leave it with a device that isn't there", async ({ inbox: _, app, signal }) => {
  const w = await openWindow(app);
  await w.getByTestId("chat-connect-signal").click();
  await w.getByTestId("chat-link-start").click();
  await signal.asked("link");
  signal.say({ type: "scanned" });
  await w.waitForTimeout(300);
  await w.keyboard.press("Escape");
  await expect(w.getByTestId("chat-link")).toHaveCount(0);
  await signal.link();
  await expect(account(w)).toHaveCount(1);
  await expect(chatRow(w, ROSA)).toContainText("Rosa Diaz");
});

it("with the window closed, a new message is announced", async ({ inbox: _, app, signal }) => {
  const w = await linked(app, signal);
  await closeWindow(w, app);
  await signal.receive(ROSA, ROSA, "Are you there?");
  await expect.poll(async () => JSON.stringify(await toasts(app))).toContain("Are you there?");
});
