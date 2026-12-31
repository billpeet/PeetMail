import { beforeEach, expect, it, vi } from "vitest";
import { chatVisibility } from "./accounts.svelte";
import { chatApi, dotOf, fromKey, keyOf, labelOf, type AccountChat, type AccountId, type ChatAccount, type ChatMessage, type Hit, type LiveStatus } from "./chat";
import { chat } from "./chat.svelte.js";
import { PeopleSearch } from "./chatPeople.svelte.js";

beforeEach(() => {
  vi.restoreAllMocks();
  chatVisibility.set([]);
  Object.assign(chat, { accounts: null, chats: [], feeds: {}, loaded: {}, drafts: {}, outbox: [], overlay: null, connecting: null, undoable: null, toast: null, view: "inbox", cursorKey: null });
  chat.closeChat();
});

it("a live status asked for doesn't replace one announced since", async () => {
  let answer = (_: LiveStatus) => {};
  vi.spyOn(chatApi, "accounts").mockResolvedValue([{ id: "teams:1", provider: "teams", name: "boris@peetmail.test", connected: true, unlinked: false, unread: 0 }]);
  vi.spyOn(chatApi, "start").mockResolvedValue({ chats: [], drafts: {}, outbox: [] });
  vi.spyOn(chatApi, "refresh").mockResolvedValue({ chats: [], next: null });
  vi.spyOn(chatApi, "live").mockImplementation(() => new Promise((done) => (answer = done)));
  const begun = chat.init();
  await vi.waitFor(() => expect(chatApi.live).toHaveBeenCalled());

  chat.liveStatus({ accountId: "teams:1", state: "live", detail: null });
  answer({ state: "connecting", detail: null });
  await begun;
  expect(chat.live[0].state).toBe("live");
});

const teams: ChatAccount = { id: "teams:1", provider: "teams", name: "boris@peetmail.test", connected: true, unlinked: false, unread: 0 };
const phone: ChatAccount = { id: "whatsapp:1", provider: "whatsapp", name: "+61400000001", connected: true, unlinked: false, unread: 0 };
const unread = (id: string, done = false) => ({ id, title: id, members: [], unread: true, done, lastAt: "2026-12-01T00:00:00Z", wakeAt: null }) as unknown as AccountChat;
const at = (id: string, lastAt: string) => ({ ...unread(id), lastAt });

/** Both accounts with these chats, as the window finds them when it opens. */
async function both(inTeams: AccountChat[], onPhone: AccountChat[]) {
  const chats: Record<AccountId, AccountChat[]> = { "teams:1": inTeams, "whatsapp:1": onPhone };
  const page = { messages: [{ id: "m", createdAt: "2026-12-01T00:00:00Z" } as ChatMessage], more: false };
  vi.spyOn(chatApi, "wanted").mockResolvedValue(null);
  vi.spyOn(chatApi, "accounts").mockResolvedValue([teams, phone]);
  vi.spyOn(chatApi, "start").mockImplementation(async (id) => ({ chats: chats[id], drafts: {}, outbox: [] }));
  vi.spyOn(chatApi, "refresh").mockImplementation(async (id) => ({ chats: chats[id], next: null }));
  vi.spyOn(chatApi, "live").mockResolvedValue({ state: "live", detail: null });
  vi.spyOn(chatApi, "cached").mockResolvedValue(page);
  vi.spyOn(chatApi, "sync").mockResolvedValue(page);
  vi.stubGlobal("document", { hasFocus: () => true });
  await chat.init();
}
const listed = () => chat.visible.map((c) => c.key);

it("every account's chats are in one list, latest first", async () => {
  await both([at("a", "2026-12-01T00:00:00Z"), at("b", "2026-12-03T00:00:00Z")], [at("a", "2026-12-02T00:00:00Z")]);
  expect(listed()).toEqual(["teams:1/b", "whatsapp:1/a", "teams:1/a"]);
  // What arrives goes among them, and only replaces its own account's.
  chat.arrived({ accountId: "whatsapp:1", chats: [at("a", "2026-12-04T00:00:00Z"), at("c", "2026-11-01T00:00:00Z")], changed: [] });
  expect(listed()).toEqual(["whatsapp:1/a", "teams:1/b", "teams:1/a", "whatsapp:1/c"]);
});

it("hiding an account takes its chats and open chat out of view, still counted, and asks its service nothing", async () => {
  await both([unread("a")], [unread("b"), unread("put away", true)]);
  await chat.openChat("whatsapp:1/b");
  vi.mocked(chatApi.refresh).mockClear();
  chat.toggleAccount("whatsapp:1");
  expect(listed()).toEqual(["teams:1/a"]);
  expect([chat.openKey, chat.cursorKey]).toEqual([null, "teams:1/a"]);
  await chat.refresh();
  expect(vi.mocked(chatApi.refresh).mock.calls).toEqual([["teams:1"]]);
  chat.arrived({ accountId: "whatsapp:1", chats: [unread("b"), unread("c"), unread("put away", true)], changed: [] });
  expect(listed()).toEqual(["teams:1/a"]);
  expect(chat.unread).toEqual({ "teams:1": 1, "whatsapp:1": 2 });
  // One always stays.
  chat.toggleAccount("teams:1");
  expect(chat.shown.map((a) => a.id)).toEqual(["teams:1"]);
  chat.toggleAccount("whatsapp:1");
  expect(listed()).toEqual(["teams:1/a", "whatsapp:1/b", "whatsapp:1/c"]);
});

it("a goes through the accounts one at a time, then shows them all", async () => {
  await both([unread("a")], [unread("b")]);
  const seen = [1, 2, 3].map(() => (chat.nextAccount(), listed()));
  expect(seen).toEqual([["teams:1/a"], ["whatsapp:1/b"], ["teams:1/a", "whatsapp:1/b"]]);
});

it("what's hidden stays hidden the next time, unless a notification from it is clicked", async () => {
  chatVisibility.set(["whatsapp:1", "whatsapp:9"]);
  await both([unread("a")], [unread("b")]);
  expect(listed()).toEqual(["teams:1/a"]);
  expect(vi.mocked(chatApi.refresh).mock.calls).toEqual([["teams:1"]]);
  expect(chatVisibility.hidden, "an account that's gone isn't remembered").toEqual(["whatsapp:1"]);
  vi.mocked(chatApi.wanted).mockResolvedValue("whatsapp:1");
  await chat.showWanted();
  expect(listed()).toEqual(["teams:1/a", "whatsapp:1/b"]);
});

it("one account failing leaves the other's chats alone, and says whose it is", async () => {
  await both([unread("a")], [unread("b")]);
  vi.mocked(chatApi.refresh).mockImplementation(async (id) => {
    if (id === "teams:1") throw "offline";
    return { chats: [unread("b"), unread("c")], next: null };
  });
  await chat.refresh();
  expect(chat.errors).toEqual([{ accountId: "teams:1", text: "offline" }]);
  expect(listed()).toEqual(["teams:1/a", "whatsapp:1/b", "whatsapp:1/c"]);
});

it("everything done to a chat goes to its own account, also when both have one by that id", async () => {
  await both([unread("same")], [unread("same")]);
  const calls = (["send", "mark", "done", "mute", "draft", "react", "discard", "edit", "file"] as const).map((name) => vi.spyOn(chatApi, name as "send").mockResolvedValue(undefined as never));
  for (const id of ["whatsapp:1", "teams:1"] as const) {
    calls.forEach((c) => c.mockClear());
    await chat.openChat(keyOf(id, "same"));
    const m = { id: "m", mine: true, reactions: [], editText: "was" } as unknown as ChatMessage;
    chat.setDraft(chat.openKey!, { text: "Hello" });
    chat.flushDrafts();
    chat.send({ text: "Hello", mentions: [], images: [], quote: null });
    chat.editing = m;
    await chat.saveEdit("now");
    await chat.react(m, "👍");
    await chat.openFile(m);
    chat.toggleMute();
    chat.discard(chat.outbox[0].id);
    chat.toggleDone();
    for (const c of calls) expect(c.mock.calls.map((a) => a[0]), c.getMockName()).toEqual([id]);
    expect(chat.chats.find((c) => c.accountId !== id)?.done, "the other one's as it was").toBe(id === "teams:1");
  }
});

it("a message that couldn't go shows only in its own chat", async () => {
  await both([unread("same")], [unread("same")]);
  vi.spyOn(chatApi, "send").mockRejectedValue("offline");
  await chat.openChat("whatsapp:1/same");
  chat.send({ text: "Hello", mentions: [], images: [], quote: null });
  await vi.waitFor(() => expect(chat.outbox[0].state).toBe("failed"));
  expect(chat.messages.length).toBe(2);
  await chat.openChat("teams:1/same");
  expect(chat.messages.length).toBe(1);
});

it("searching covers the accounts on screen, newest first", async () => {
  await both([unread("a")], [unread("b")]);
  const hit = (chatId: string, at: string) => ({ chatId, id: at, at }) as Hit;
  const asked = vi.spyOn(chatApi, "search").mockImplementation(async (id) => (id === "teams:1" ? [hit("a", "2026-12-03T00:00:00Z"), hit("a", "2026-12-01T00:00:00Z")] : [hit("b", "2026-12-02T00:00:00Z")]));
  expect((await chat.search("lunch")).map((h) => h.chat)).toEqual(["teams:1/a", "whatsapp:1/b", "teams:1/a"]);
  asked.mockClear();
  chat.toggleAccount("whatsapp:1");
  await chat.search("lunch");
  expect(asked.mock.calls).toEqual([["teams:1", "lunch"]]);
});

it("people found later go below, and an earlier search's don't show at all", async () => {
  const answers: Record<string, (names: string[]) => void> = {};
  vi.spyOn(chatApi, "people").mockImplementation((id, q) => new Promise((done) => (answers[`${id} ${q}`] = (names) => done(names.map((name) => ({ id: name, name, email: null, guest: false }))))));
  const people = new PeopleSearch();
  people.look(["teams:1", "whatsapp:1"], "sa");
  people.look(["teams:1", "whatsapp:1"], "sam");
  answers["whatsapp:1 sam"](["Sam"]);
  answers["teams:1 sa"](["Sally"]);
  await vi.waitFor(() => expect(people.waiting).toBe(1));
  answers["teams:1 sam"](["Sam Carter"]);
  await vi.waitFor(() => expect(people.waiting).toBe(0));
  expect(people.found.map((p) => [p.accountId, p.name])).toEqual([["whatsapp:1", "Sam"], ["teams:1", "Sam Carter"]]);
});

it("accounts are told apart by colour, and by name when a service has two", () => {
  const all = [teams, { ...teams, id: "teams:2" as const, name: "work@peetmail.test" }, phone];
  expect(new Set(all.map((a) => dotOf(all, a.id))).size).toBe(3);
  expect(all.map((a) => labelOf(all, a.id))).toEqual(["Teams (boris@peetmail.test)", "Teams (work@peetmail.test)", "WhatsApp"]);
  // A chat's id can have anything in it.
  expect(fromKey(keyOf("teams:2", "19:a/b@thread.v2"))).toEqual({ accountId: "teams:2", chatId: "19:a/b@thread.v2" });
});

it("deleting asks first only where it can't be undone", async () => {
  await both([unread("a")], [unread("a")]);
  const gone = vi.spyOn(chatApi, "delete").mockResolvedValue();
  const m = { id: "m1", mine: true } as ChatMessage;
  await chat.openChat("whatsapp:1/a");
  chat.remove(m);
  expect(chat.overlay).toBe("delete");
  expect(gone).not.toHaveBeenCalled();
  chat.confirmDelete();
  await vi.waitFor(() => expect(gone).toHaveBeenCalledWith("whatsapp:1", "a", "m1", false));
  await Promise.resolve();
  expect(chat.overlay).toBeNull();
  expect(chat.undoable, "nothing to undo").toBeNull();
  gone.mockClear();
  await chat.openChat("teams:1/a");
  chat.remove(m);
  expect(gone).toHaveBeenCalledWith("teams:1", "a", "m1", false);
  await vi.waitFor(() => expect(chat.undoable).not.toBeNull());
});

it("shows only the code of the link being waited for", async () => {
  const code = (id: number) => ({ id, state: "code" as const, size: 29, path: `M${id}` });
  vi.spyOn(chatApi, "linkWhatsApp").mockResolvedValue(7);
  const cancelled = vi.spyOn(chatApi, "cancelWhatsApp").mockResolvedValue();
  chat.overlay = null;
  await chat.linked(code(6));
  expect(chat.link).toBeNull();
  chat.overlay = "link";
  await chat.startLink();
  await chat.linked(code(6));
  expect(chat.link).toBeNull();
  await chat.linked(code(7));
  expect(chat.link).toMatchObject({ path: "M7" });
  chat.overlay = null;
  chat.cancelLink();
  expect(cancelled).toHaveBeenCalledOnce();
  expect(chat.link).toBeNull();
});

it("a link given up earlier doesn't end the one being made", async () => {
  await both([], []);
  vi.spyOn(chatApi, "linkWhatsApp").mockResolvedValue(7);
  vi.spyOn(chatApi, "cancelWhatsApp").mockResolvedValue();
  chat.overlay = "link";
  await chat.startLink();
  await chat.linked({ id: 6, state: "done", accountId: "whatsapp:1" });
  expect(chat.overlay).toBe("link");
  expect(chat.accounts?.length, "it is linked, though").toBe(2);
  chat.overlay = null;
  chat.cancelLink();
});

it("the same phone linked again takes the old one's place, and is shown", async () => {
  await both([unread("a")], [unread("b")]);
  chat.toggleAccount("whatsapp:1");
  await chat.openChat("teams:1/a");
  chat.setDraft("whatsapp:1/b", { text: "for the old one" });
  vi.mocked(chatApi.accounts).mockResolvedValue([teams, { ...phone, id: "whatsapp:2" }]);
  vi.mocked(chatApi.start).mockResolvedValue({ chats: [unread("b")], drafts: { b: { text: "kept", mentions: [], images: [], quote: null } }, outbox: [] });
  vi.mocked(chatApi.refresh).mockResolvedValue({ chats: [unread("b")], next: null });
  await chat.linked({ id: 8, state: "done", accountId: "whatsapp:2" });
  expect(chat.chats.filter((c) => c.accountId !== "teams:1").map((c) => c.key)).toEqual(["whatsapp:2/b"]);
  expect(chat.shown.map((a) => a.id)).toEqual(["teams:1", "whatsapp:2"]);
  expect(Object.keys(chat.drafts)).toEqual(["whatsapp:2/b"]);
  expect(chat.openKey, "what was open in another account stays").toBe("teams:1/a");
});

it("something arriving doesn't read a chat that's only passed by", async () => {
  await both([], [unread("a"), unread("b")]);
  const marked = vi.spyOn(chatApi, "mark").mockResolvedValue();
  vi.useFakeTimers();
  await chat.openChat("whatsapp:1/a", { skim: true });
  chat.arrived({ accountId: "whatsapp:1", chats: [unread("a"), unread("b")], changed: ["b"] });
  await vi.advanceTimersByTimeAsync(300);
  expect(marked).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(600);
  expect(marked.mock.calls).toEqual([["whatsapp:1", "a", false]]);
  vi.useRealTimers();
});

it("a chat that turns out to be with a number goes on under that, with what's being written", async () => {
  const was = { ...unread("111@lid"), unread: false };
  const is = { ...unread("222@s.whatsapp.net"), unread: false };
  await both([], [was]);
  vi.spyOn(chatApi, "whatsAppChat").mockResolvedValue(is.id);
  vi.spyOn(chatApi, "draft").mockResolvedValue();
  await chat.openChat(keyOf("whatsapp:1", was.id));
  chat.setDraft(keyOf("whatsapp:1", was.id), { text: "half a sent" });
  chat.arrived({ accountId: "whatsapp:1", chats: [is], changed: [is.id] });
  expect(chat.chats.map((c) => c.id)).toEqual([is.id]);
  await vi.waitFor(() => expect(chat.openKey).toBe(keyOf("whatsapp:1", is.id)));
  expect(chat.draft(keyOf("whatsapp:1", is.id)).text).toBe("half a sent");
  // Deleted on the phone: not open any more either.
  chat.arrived({ accountId: "whatsapp:1", chats: [], changed: [is.id] });
  await vi.waitFor(() => expect(chat.openKey).toBeNull());
  expect(chat.chats).toEqual([]);
});
