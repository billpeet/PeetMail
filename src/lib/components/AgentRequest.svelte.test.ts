// @vitest-environment happy-dom
import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { AgentCard, AgentChatCard, AgentMailCard } from "../api";

const fake = vi.hoisted(() => ({ cards: {} as Record<string, unknown>, calls: [] as unknown[][], fails: "", changed: () => {} }));
vi.mock("#lib/api.js", () => ({
  onAgentRequests: async (cb: () => void) => ((fake.changed = cb), () => {}),
  onDraftsChanged: async () => () => {},
  onChatsArrived: async () => () => {},
  requestsApi: {
    waiting: async () => Object.values(fake.cards as Record<string, AgentCard>).map((c) => (c.what === "mail" ? { what: c.what, id: c.id, to: c.to.map((r) => r.address), subject: c.subject } : { what: c.what, id: c.id, chat: c.chat, act: c.act, text: c.text ?? "" })),
    card: async (id: string) => structuredClone(fake.cards[id] ?? null),
    approve: async (id: string, token: string) => {
      if (fake.fails) throw fake.fails;
      fake.calls.push(["approve", id, token]);
      delete fake.cards[id];
      return { id: 1, sendAt: "", scheduled: false };
    },
    approveInChat: async (id: string, token: string) => (fake.calls.push(["in chat", id, token]), delete fake.cards[id], fake.fails || null),
    decline: async (id: string) => (fake.calls.push(["decline", id]), void delete fake.cards[id]),
    takeOver: async (id: string) => {
      fake.calls.push(["edit", id]);
      const { what } = fake.cards[id] as AgentCard;
      delete fake.cards[id];
      return what === "mail" ? 7 : null;
    },
  },
}));
vi.mock("#lib/chat.js", async (original) => ({ ...(await original<object>()), chatApi: { open: async () => void fake.calls.push(["chat window"]) } }));
vi.mock("#lib/mail.svelte.js", () => {
  const mail = { overlay: null as string | null, toasts: [] as string[], showToast: (t: { text: string }) => mail.toasts.push(t.text), agentSent: () => {}, openSavedDraft: async (id: number) => void fake.calls.push(["open", id]) };
  return { mail };
});

import { agentRequests } from "../agentRequests.svelte";
import { keymap } from "../keys.svelte";
import { mail } from "../mail.svelte";
import AgentRequest from "./AgentRequest.svelte";

const person = (address: string, over = {}) => ({ address, neverWritten: false, added: false, ...over });
const card = (id: string, over: Partial<AgentMailCard> = {}): AgentMailCard => ({ what: "mail", id, draft: 7, kind: "new", askedAt: "", account: "ana@x.com", shared: false, to: [person("sam@x.com")], cc: [], bcc: [], subject: "Lunch", text: "Tuesday?", hidden: false, unsure: false, files: [], remindAt: null, original: null, problem: null, token: `${id}1`, ...over });
const line = (text: string, over = {}) => ({ from: "Sam", mine: false, at: "2026-10-01T10:00:00Z", text, event: false, unread: false, ...over });
const inChat = (id: string, over: Partial<AgentChatCard> = {}): AgentChatCard => ({ what: "chat", id, askedAt: "", act: "send", accountId: "whatsapp:1", account: "+61 400", chat: "The crew", group: true, people: [{ name: "Sam", address: null }, { name: "Lee", address: "lee@x.com" }], peopleCount: 4, neverWritten: false, text: "Friday\u200b", emoji: null, on: true, insteadOf: null, about: null, recent: [line("Tuesday?")], moreUnread: false, writtenSince: false, problem: null, token: `${id}1`, ...over });
const box = (id: string) => document.querySelector<HTMLButtonElement>(`[data-testid=${id}]`)!;
const text = () => document.body.textContent!.replace(/\s+/g, " ");
const press = (key: string, over: KeyboardEventInit = {}) => {
  keymap.handle(new KeyboardEvent("keydown", { key, ...over }));
  flushSync();
};
const settled = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
  flushSync();
};

let shown: Record<string, unknown> | null = null;
let stop = () => {};
async function show(...cards: AgentCard[]) {
  fake.cards = Object.fromEntries(cards.map((c) => [c.id, c]));
  stop = await agentRequests.init();
  agentRequests.open();
  shown = mount(AgentRequest, { target: document.body });
  await settled();
}
beforeEach(() => {
  Object.assign(fake, { calls: [], fails: "" });
  Object.assign(mail, { overlay: null, toasts: [] });
});
const toasts = () => (mail as unknown as { toasts: string[] }).toasts;
afterEach(async () => {
  if (shown) await unmount(shown);
  shown = null;
  stop();
});

test("the card shows all of it, and points out what's odd", async () => {
  await show(
    card("a", {
      kind: "forward",
      cc: [person("eve@x.com", { neverWritten: true, added: true })],
      bcc: [person("kim@x.com")],
      text: `Hi\u200b${"\n".repeat(30)}P.S. Yes`,
      hidden: true,
      files: [{ name: "plan\u202efdp.exe", size: 2048, picture: false, forwarded: true }],
      original: { from: "Lee <lee@x.com>", at: "2026-10-01T10:00:00Z", to: ["ana@x.com"], subject: "Plan", text: "Friday?", hidden: false, unsure: false },
    }),
  );
  for (const said of ["ana@x.com", "sam@x.com", "haven't written to them before", "isn't on the message", "kim@x.com", "zero-width space", "29 empty lines", "P.S. Yes", "right to left from here", "2 KB, from the message below", "text in it that doesn't show", "Lee <lee@x.com>", "Friday?"]) expect(text()).toContain(said);
  expect(document.querySelectorAll("[data-testid=request-new]").length).toBe(1);
});

test("Ctrl+Enter sends what's shown, and the next one waits to be opened", async () => {
  await show(card("a"), card("b"));
  press("Enter", { ctrlKey: true, repeat: true });
  await settled();
  expect(fake.calls).toEqual([]);
  press("Enter", { ctrlKey: true });
  await settled();
  expect(fake.calls).toEqual([["approve", "a", "a1"]]);
  expect([mail.overlay, (mail as unknown as { toasts: string[] }).toasts]).toEqual([null, []]);
  // The same keys again are for whatever is there now.
  press("Enter", { ctrlKey: true });
  press("x");
  await settled();
  expect(fake.calls.length).toBe(1);
  expect(agentRequests.waiting.map((w) => w.id)).toEqual(["b"]);
});

test("one that changed can't be sent until you've seen what it says now", async () => {
  await show(card("a"));
  fake.cards.a = card("a", { text: "Wednesday?", token: "a2" });
  fake.changed();
  await settled();
  expect(text()).toContain("has changed since you opened it");
  expect(box("request-text").textContent).toContain("Tuesday?");
  expect(box("request-send").disabled).toBe(true);
  press("Enter", { ctrlKey: true });
  await settled();
  expect(fake.calls).toEqual([]);
  box("request-again").click();
  flushSync();
  expect(box("request-text").textContent).toContain("Wednesday?");
  press("Enter", { ctrlKey: true });
  await settled();
  expect(fake.calls).toEqual([["approve", "a", "a2"]]);
});

test("it says why it can't be sent, and stays when sending fails", async () => {
  await show(card("a", { problem: "You have this draft open." }));
  expect([text().includes("You have this draft open."), box("request-send").disabled]).toEqual([true, true]);
  // It was closed, unchanged.
  fake.cards.a = card("a", { token: "a2" });
  fake.changed();
  await settled();
  expect(box("request-send").disabled).toBe(false);
  fake.fails = "The attachments add up to 30 MB";
  box("request-send").click();
  await settled();
  expect(text()).toContain("The attachments add up to 30 MB");
  expect([mail.overlay, agentRequests.waiting.length]).toEqual(["agentrequest", 1]);
});

test("e takes it over, x turns it down, j and k look at the others", async () => {
  await show(card("a"), card("b", { subject: "Dinner" }), card("c"));
  press("j");
  await settled();
  expect(text()).toContain("Dinner");
  expect(text()).toContain("2 of 3");
  press("e");
  await settled();
  expect(fake.calls).toEqual([["edit", "b"], ["open", 7]]);
  agentRequests.open("c");
  await settled();
  press("x");
  await settled();
  expect(fake.calls.at(-1)).toEqual(["decline", "c"]);
  expect(agentRequests.waiting.map((w) => w.id)).toEqual(["a"]);
});

test("one that's withdrawn while you look at it goes, and says so", async () => {
  await show(card("a"));
  delete fake.cards.a;
  fake.changed();
  await settled();
  expect(mail.overlay).toBeNull();
  expect(toasts().at(-1)).toContain("isn't asking for that any more");
});

test("a chat's card shows who's in it and how it goes, and a new message is no reason to look again", async () => {
  await show(inChat("a", { neverWritten: true, about: line("Tuesday or Friday?") }));
  for (const said of ["send this message", "WhatsApp +61 400", "The crew", "haven't written in it before", "4 people", "Sam, Lee <lee@x.com> and 2 more", "zero-width space", "there's no Undo", "Tuesday or Friday?", "Tuesday?"]) expect(text()).toContain(said);
  fake.cards.a = inChat("a", { neverWritten: true, about: line("Tuesday or Friday?"), recent: [line("Tuesday?"), line("Hello?")], writtenSince: true });
  fake.changed();
  await settled();
  expect(text()).toContain("Hello?");
  expect(text()).toContain("after the agent had read it");
  press("Enter", { ctrlKey: true });
  await settled();
  expect(fake.calls).toEqual([["in chat", "a", "a1"]]);
  expect(toasts()).toEqual(["Sending…"]);
});

test("a chat to be marked as read has to be seen as it is now", async () => {
  await show(inChat("a", { act: "read", text: null }));
  expect([box("request-edit"), box("request-send").textContent!.includes("Mark as read")]).toEqual([null, true]);
  press("e");
  fake.cards.a = inChat("a", { act: "read", text: null, recent: [line("Tuesday?"), line("Hello?", { unread: true })], token: "a2" });
  fake.changed();
  await settled();
  press("Enter", { ctrlKey: true });
  await settled();
  expect(fake.calls).toEqual([]);
  expect(text()).not.toContain("Hello?");
  box("request-again").click();
  flushSync();
  expect(text()).toContain("Hello?");
  press("Enter", { ctrlKey: true });
  await settled();
  expect(fake.calls).toEqual([["in chat", "a", "a2"]]);
});

test("it says what a reaction replaces, and why one didn't work", async () => {
  await show(inChat("a", { act: "react", text: null, emoji: "👍", insteadOf: "😡", about: line("Tuesday?") }));
  expect(text()).toContain("👍goes on this message, and your 😡 comes off");
  fake.fails = "PeetMail isn't connected";
  box("request-send").click();
  await settled();
  expect([mail.overlay, toasts()]).toEqual([null, ["That didn't work: PeetMail isn't connected"]]);
});

test("editing a chat message goes on in the chat window", async () => {
  await show(inChat("a"));
  press("e");
  await settled();
  expect(fake.calls).toEqual([["edit", "a"], ["chat window"]]);
});
