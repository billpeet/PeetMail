import { beforeEach, expect, it, vi } from "vitest";
import { chatVisibility } from "./accounts.svelte";
import { chatApi, dotOf, fromKey, keyOf, labelOf, type AccountChat, type AccountId, type ChatAccount, type ChatMessage, type Hit, type LiveStatus, type Quote } from "./chat";
import { chat } from "./chat.svelte.js";
import { PeopleSearch } from "./chatPeople.svelte.js";

beforeEach(() => {
  vi.restoreAllMocks();
  chatVisibility.set([]);
  Object.assign(chat, { accounts: null, chats: [], feeds: {}, loaded: {}, drafts: {}, outbox: [], overlay: null, connecting: null, undoable: null, snoozing: null, deleting: null, toast: null, view: "inbox", cursorKey: null });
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

it("a message that got there while the chat was loading stays in it", async () => {
  await both([unread("a")], [unread("b")]);
  const old = { id: "m", createdAt: "2026-12-01T00:00:00Z" } as ChatMessage;
  const mine = { id: "mine", createdAt: "2026-12-01T00:01:00Z" } as ChatMessage;
  let answer = (_: { messages: ChatMessage[]; more: boolean }) => {};
  const slow = () => new Promise<{ messages: ChatMessage[]; more: boolean }>((done) => (answer = done));
  const shown = () => chat.thread?.messages.map((m) => m.id);

  // Opened, and written in before the service has said what there is.
  vi.mocked(chatApi.sync).mockImplementationOnce(slow);
  const opened = chat.openChat("whatsapp:1/b");
  await vi.waitFor(() => expect(chatApi.sync).toHaveBeenCalled());
  chat.sent({ accountId: "whatsapp:1", chatId: "b", id: "x", message: mine });
  expect(shown()).toEqual(["m", "mine"]);
  answer({ messages: [old], more: false });
  await opened;
  expect(shown()).toEqual(["m", "mine"]);

  // The same when something else arrives in it.
  const next = { id: "next", createdAt: "2026-12-01T00:02:00Z" } as ChatMessage;
  vi.mocked(chatApi.cached).mockClear().mockImplementationOnce(slow);
  chat.arrived({ accountId: "whatsapp:1", chats: [unread("b")], changed: ["b"] });
  await vi.waitFor(() => expect(chatApi.cached).toHaveBeenCalled());
  chat.sent({ accountId: "whatsapp:1", chatId: "b", id: "y", message: next });
  answer({ messages: [old, mine], more: false });
  await vi.waitFor(() => expect(shown()).toEqual(["m", "mine", "next"]));

  // What's loaded after that is how it is: it may have been deleted on the phone.
  await chat.openChat("whatsapp:1/b");
  expect(shown()).toEqual(["m"]);
});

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
  vi.spyOn(chatApi, "snooze").mockResolvedValue();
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
  vi.spyOn(chatApi, "link").mockResolvedValue(7);
  const cancelled = vi.spyOn(chatApi, "cancelLink").mockResolvedValue();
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
  vi.spyOn(chatApi, "link").mockResolvedValue(7);
  vi.spyOn(chatApi, "cancelLink").mockResolvedValue();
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
  vi.spyOn(chatApi, "now").mockResolvedValue(is.id);
  vi.spyOn(chatApi, "draft").mockResolvedValue();
  await chat.openChat(keyOf("whatsapp:1", was.id));
  chat.setDraft(keyOf("whatsapp:1", was.id), { text: "half a sent" });
  const { opened } = chat;
  chat.editing = { id: "m" } as ChatMessage;
  chat.arrived({ accountId: "whatsapp:1", chats: [is], changed: [is.id] });
  expect(chat.open?.id, "stays open until it's known where it went").toBe(was.id);
  await vi.waitFor(() => expect(chat.openKey).toBe(keyOf("whatsapp:1", is.id)));
  expect(chat.chats.map((c) => c.id)).toEqual([is.id]);
  expect([chat.opened, chat.editing?.id], "the same thread, so the cursor stays in it").toEqual([opened, "m"]);
  expect(chat.draft(keyOf("whatsapp:1", is.id)).text).toBe("half a sent");
  // Deleted on the phone: not open any more either.
  chat.arrived({ accountId: "whatsapp:1", chats: [], changed: [is.id] });
  await vi.waitFor(() => expect(chat.openKey).toBeNull());
  expect(chat.chats).toEqual([]);
});

const gone = { ...unread("111@lid"), unread: false };
const known = { ...unread("222@s.whatsapp.net"), unread: false };
const LID = keyOf("whatsapp:1", gone.id);
const PN = keyOf("whatsapp:1", known.id);

it("a draft and a message that didn't go stay with a chat that gets another id while it isn't open", async () => {
  await both([unread("a")], [gone]);
  vi.spyOn(chatApi, "now").mockResolvedValue(known.id);
  const saved = vi.spyOn(chatApi, "draft").mockResolvedValue();
  vi.spyOn(chatApi, "send").mockRejectedValue("offline");
  await chat.openChat(LID);
  chat.send({ text: "Hello", mentions: [], images: [], quote: null });
  await vi.waitFor(() => expect(chat.outbox[0].state).toBe("failed"));
  chat.setDraft(LID, { text: "half" });
  await chat.openChat("teams:1/a");
  chat.arrived({ accountId: "whatsapp:1", chats: [known], changed: [] });
  await vi.waitFor(() => expect(chat.draft(PN).text).toBe("half"));
  expect([chat.openKey, chat.outbox[0].chat]).toEqual(["teams:1/a", PN]);
  chat.flushDrafts();
  expect(saved.mock.calls.map((c) => c.slice(0, 2)), "and never under the old one").toEqual([["whatsapp:1", known.id]]);
});

it("snoozing is about the chat it was asked for, not the one highlighted by then", async () => {
  await both([unread("a")], [gone]);
  vi.spyOn(chatApi, "now").mockResolvedValue(known.id);
  const snoozed = vi.spyOn(chatApi, "snooze").mockResolvedValue();
  const ask = () => {
    chat.cursorKey = chat.chats.find((c) => c.accountId === "whatsapp:1")!.key;
    chat.askSnooze();
  };
  ask();
  chat.cursorKey = "teams:1/a";
  chat.arrived({ accountId: "whatsapp:1", chats: [known], changed: [] });
  await vi.waitFor(() => expect(chat.snoozing).toBe(PN));
  chat.snooze(new Date(Date.now() + 60_000));
  expect(snoozed.mock.calls.map((c) => c.slice(0, 2))).toEqual([["whatsapp:1", known.id]]);
  // Deleted on the phone while the user is choosing.
  ask();
  chat.arrived({ accountId: "whatsapp:1", chats: [], changed: [] });
  await vi.waitFor(() => expect(chat.overlay).toBeNull());
  snoozed.mockClear();
  chat.snooze(new Date());
  expect(snoozed).not.toHaveBeenCalled();
});

it("deleting is about the chat it was asked in, and nothing under the question can be undone meanwhile", async () => {
  await both([unread("a")], [unread("b")]);
  const deleted = vi.spyOn(chatApi, "delete").mockResolvedValue();
  await chat.openChat("whatsapp:1/b");
  const undone = vi.fn();
  chat.undoable = undone;
  chat.remove({ id: "m", mine: true } as ChatMessage);
  chat.undo();
  expect(undone).not.toHaveBeenCalled();
  await chat.openChat("teams:1/a");
  chat.confirmDelete();
  expect(deleted.mock.calls).toEqual([["whatsapp:1", "b", "m", false]]);
});

it("undoing something from the list leaves the keys with the chat that's open", async () => {
  await both([unread("a")], [unread("b")]);
  vi.spyOn(chatApi, "done").mockResolvedValue();
  vi.spyOn(chatApi, "mark").mockResolvedValue();
  chat.cursorKey = "teams:1/a";
  chat.toggleDone();
  await chat.openChat("whatsapp:1/b");
  chat.undo();
  expect([chat.current?.key, chat.openKey]).toEqual(["whatsapp:1/b", "whatsapp:1/b"]);
  expect(listed()).toContain("teams:1/a");
});

it("a chat that couldn't be marked read isn't tried again with whatever else arrives", async () => {
  await both([unread("a")], [unread("b")]);
  const marked = vi.spyOn(chatApi, "mark").mockRejectedValue("429");
  await chat.openChat("teams:1/a");
  await vi.waitFor(() => expect(chat.open?.unread).toBe(true));
  const before = marked.mock.calls.length;
  for (let i = 0; i < 3; i++) chat.arrived({ accountId: "whatsapp:1", chats: [unread("b")], changed: ["b"] });
  chat.arrived({ accountId: "teams:1", chats: [unread("a")], changed: ["a"] });
  await new Promise((done) => setTimeout(done, 20));
  expect(marked.mock.calls.length).toBe(before);
  // Something new in it is worth another go.
  chat.arrived({ accountId: "teams:1", chats: [at("a", "2026-12-02T00:00:00Z")], changed: ["a"] });
  await vi.waitFor(() => expect(marked.mock.calls.length).toBe(before + 1));
});

it("one account's answer doesn't mark another's chat read", async () => {
  await both([{ ...unread("a"), unread: false }], [unread("b")]);
  const marked = vi.spyOn(chatApi, "mark").mockResolvedValue();
  await chat.openChat("teams:1/a");
  chat.chats = chat.chats.map((c) => ({ ...c, unread: true }));
  let answer = () => {};
  vi.mocked(chatApi.refresh).mockImplementation((id) => (id === "teams:1" ? new Promise((done) => (answer = () => done({ chats: [], next: null }))) : Promise.resolve({ chats: [unread("b")], next: null })));
  const running = chat.refresh();
  await new Promise((done) => setTimeout(done, 20));
  expect(marked).not.toHaveBeenCalled();
  answer();
  await running;
});

it("a reply that got here before word that mine did stays new, and below it", async () => {
  await both([], [at("b", "2026-12-01T00:00:00Z")]);
  vi.spyOn(chatApi, "mark").mockResolvedValue();
  await chat.openChat("whatsapp:1/b");
  const reply = { id: "r", createdAt: "2026-12-01T00:00:09Z" } as ChatMessage;
  chat.loaded = { "whatsapp:1/b": { messages: [reply], more: false } };
  chat.closeChat();
  chat.arrived({ accountId: "whatsapp:1", chats: [{ ...at("b", reply.createdAt), preview: "Hurry" }], changed: [] });
  chat.sent({ accountId: "whatsapp:1", chatId: "b", id: "local", message: { id: "mine", createdAt: "2026-12-01T00:00:05Z" } as ChatMessage });
  expect(chat.loaded["whatsapp:1/b"].messages.map((m) => m.id)).toEqual(["mine", "r"]);
  expect(chat.chats[0]).toMatchObject({ unread: true, preview: "Hurry", lastAt: reply.createdAt });
});

it("a new chat that was given up on doesn't open", async () => {
  await both([], [unread("b")]);
  vi.spyOn(chatApi, "create").mockResolvedValue(unread("new"));
  let wanted = false;
  await chat.openChat("whatsapp:1/b");
  expect(await chat.create("teams:1", [], null, () => wanted)).toBe(false);
  expect(chat.openKey).toBe("whatsapp:1/b");
  wanted = true;
  chat.toggleAccount("teams:1");
  expect(await chat.create("teams:1", [], null, () => wanted), "nor in an account that's hidden by now").toBe(false);
  chat.toggleAccount("teams:1");
  expect(await chat.create("teams:1", [], null, () => wanted)).toBe(true);
  expect(chat.openKey).toBe("teams:1/new");
});

it("what's read from disk doesn't undo what has happened since", async () => {
  await both([], []);
  let answer = (_: Awaited<ReturnType<typeof chatApi.start>>) => {};
  const now = { chats: [at("b", "2026-12-05T00:00:00Z")], drafts: { b: { text: "old", mentions: [], images: [], quote: null } }, outbox: [] };
  vi.mocked(chatApi.accounts).mockResolvedValue([teams, { ...phone, id: "whatsapp:2" }]);
  vi.mocked(chatApi.start).mockImplementationOnce(() => new Promise((done) => (answer = done))).mockResolvedValue(now);
  vi.mocked(chatApi.refresh).mockResolvedValue({ chats: now.chats, next: null });
  const begun = chat.accountsChanged();
  await vi.waitFor(() => expect(chat.feeds["whatsapp:2"]).toBeTruthy());
  chat.arrived({ accountId: "whatsapp:2", chats: now.chats, changed: [] });
  chat.setDraft("whatsapp:2/b", { text: "newer" });
  answer({ ...now, chats: [], outbox: [{ id: "x", chatId: "b", at: 1, state: "sending", error: null, out: { text: "", mentions: [], images: [], quote: null } }] });
  await begun;
  expect(listed()).toEqual(["whatsapp:2/b"]);
  expect([chat.draft("whatsapp:2/b").text, chat.outbox]).toEqual(["newer", []]);
});

it("an account that's signed out goes at once, and its number means nothing to the next", async () => {
  await both([unread("a")], [unread("b")]);
  await chat.openChat("teams:1/a");
  chat.setDraft("teams:1/a", { text: "private" });
  vi.mocked(chatApi.accounts).mockResolvedValue([phone]);
  await chat.accountsChanged();
  expect([listed(), chat.openKey, chat.draft("teams:1/a").text]).toEqual([["whatsapp:1/b"], null, ""]);
  await both([unread("a")], [unread("b")]);
  chat.setDraft("teams:1/a", { text: "private" });
  vi.mocked(chatApi.accounts).mockResolvedValue([{ ...teams, name: "bob@peetmail.test" }, phone]);
  await chat.accountsChanged();
  expect(chat.draft("teams:1/a").text).toBe("");
});

it("of two looks at the accounts the last one counts", async () => {
  await both([unread("a")], [unread("b")]);
  let late = (_: ChatAccount[]) => {};
  vi.mocked(chatApi.accounts).mockImplementationOnce(() => new Promise((done) => (late = done))).mockResolvedValue([phone]);
  const first = chat.accountsChanged();
  await chat.accountsChanged();
  late([teams, phone]);
  await first;
  expect(chat.accounts?.map((a) => a.id)).toEqual(["whatsapp:1"]);
});

it("word of an earlier link that beats this one's number neither ends nor cancels it", async () => {
  await both([], []);
  let number = (_: number) => {};
  vi.spyOn(chatApi, "link").mockImplementation(() => new Promise((done) => (number = done)));
  const cancelled = vi.spyOn(chatApi, "cancelLink").mockResolvedValue();
  chat.overlay = "link";
  const begun = chat.startLink();
  await chat.linked({ id: 6, state: "done", accountId: "whatsapp:1" });
  await chat.linked({ id: 7, state: "code", size: 29, path: "M7" });
  expect(chat.overlay).toBe("link");
  number(7);
  await begun;
  expect(chat.link).toMatchObject({ path: "M7" });
  expect(cancelled).not.toHaveBeenCalled();
  chat.overlay = null;
  chat.cancelLink();
  expect(cancelled.mock.calls).toEqual([[7]]);
});

it("an agent's message you approved shows in its chat as it goes", async () => {
  await both([at("a", "2026-12-01T00:00:00Z")], [unread("b")]);
  await chat.openChat("teams:1/a");
  const out = { text: "Friday  works", mentions: [], images: [], quote: null };
  const pending = { id: "x", chatId: "a", at: Date.parse("2026-12-01T00:05:00Z"), state: "queued" as const, error: null, out };
  chat.queued({ accountId: "teams:1", pending });
  chat.queued({ accountId: "teams:1", pending });
  expect(chat.messages.map((m) => [m.id, m.pending?.state])).toEqual([["m", undefined], ["x", "sending"]]);
  // It can be tried again there.
  chat.sent({ accountId: "teams:1", chatId: "a", id: "x", error: "No connection" });
  expect(chat.messages.at(-1)?.pending).toMatchObject({ state: "failed", error: "No connection" });
  chat.sent({ accountId: "teams:1", chatId: "a", id: "x", message: { id: "n", createdAt: "2026-12-01T00:05:00Z" } as ChatMessage });
  expect([chat.messages.map((m) => m.id), chat.chats[0].preview]).toEqual([["m", "n"], "Friday works"]);
});

it("an agent's message you finish yourself goes in its chat's box, after what you've typed", async () => {
  const message = (chatId: string, text: string, quote: Quote | null = null) => ({ accountId: "whatsapp:1" as AccountId, chatId, text, quote });
  const handed = vi.spyOn(chatApi, "handed").mockResolvedValueOnce([message("b", "Friday")]);
  vi.spyOn(chatApi, "draft").mockResolvedValue();
  // The window opens for it, with that account hidden.
  chatVisibility.set(["whatsapp:1"]);
  const before = chat.handed;
  await both([unread("a")], [unread("b"), unread("c")]);
  expect([chat.openKey, chat.draft("whatsapp:1/b").text, chat.handed]).toEqual(["whatsapp:1/b", "Friday", before + 1]);
  expect(chatVisibility.isHidden("whatsapp:1")).toBe(false);

  const quote = { messageId: "m", from: "Sam", preview: "When?" };
  chat.setDraft("whatsapp:1/c", { text: "Half a ", quote });
  handed.mockResolvedValueOnce([message("c", "Friday"), message("gone", "Hi")]);
  await chat.takeHanded();
  expect([chat.openKey, chat.draft("whatsapp:1/c")]).toEqual(["whatsapp:1/c", { text: "Half a\n\nFriday", mentions: [], images: [], quote }]);
  expect(chat.toast?.error).toBe(true);
});
