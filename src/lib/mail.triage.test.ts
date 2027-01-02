import { beforeEach, describe, expect, it, vi } from "vitest";
import type { MessageRow, SavedDraft, ThreadRow } from "./api";

// A small mailbox behind the fake core: `list` is what the list shows, `threads` what the
// conversations hold by now, `calls` what the core was asked to do.
let list: ThreadRow[] = [];
let threads: Record<string, MessageRow[]> = {};
let drafts: SavedDraft[] = [];
let calls: [string, ...unknown[]][] = [];
/** Runs while an action is on its way. */
let meanwhile: () => void = () => {};
const act = (name: string, ids: string[], ...rest: unknown[]) => {
  calls.push([name, ...ids, ...rest]);
  const before = list.length;
  if (name === "archive") list = list.filter((t) => !ids.includes(t.conversationId));
  meanwhile();
  const changed = before - list.length;
  return Promise.resolve({ label: changed ? "Archived" : null, changed });
};
vi.mock("./api", () => ({
  api: {
    listSplits: () => Promise.resolve([{ name: "Inbox", unread: 3 }]),
    listThreads: () => Promise.resolve([...list]),
    listSnoozed: () => Promise.resolve([]),
    listDrafts: () => Promise.resolve(drafts),
    scheduledSends: () => Promise.resolve([]),
    recentOpens: () => Promise.resolve([]),
    recordOpen: () => Promise.resolve(),
    clearServerSearch: () => Promise.resolve(),
    // Which is answered, and who that goes to, is the core's to say (ops/compose.rs); here it's
    // the newest unless a test says another, and the sender.
    getThread: (_a: number, id: string) => {
      const all = threads[id] ?? [];
      const answered = all.find((m) => m.answerThis) ?? all.at(-1);
      return Promise.resolve(all.map((m) => ({ ...m, answerThis: m === answered })));
    },
    unsubscribeWay: () => Promise.resolve(null),
    mailRules: () => Promise.resolve({ blocked: [], blockedIn: [], images: ["news@x.com"], muted: [] }),
    threadAction: (_a: number, id: string, action: string) => act(action, [id]),
    threadsAction: (targets: { conversationId: string }[], action: string) => act(action, targets.map((t) => t.conversationId)),
    blockSender: (_a: number, id: number) => (calls.push(["block", id]), Promise.resolve("someone")),
    markViewRead: (mailbox: unknown, query: string) => (calls.push(["read", mailbox, query]), Promise.resolve({ label: "Marked as read", changed: 1 })),
    sendMessage: () => Promise.resolve({ id: 7, sendAt: new Date(Date.now() + 60_000).toISOString(), scheduled: false }),
    cancelSend: () => (calls.push(["unsend"]), Promise.resolve(null)),
    undo: () => (calls.push(["undo"]), Promise.resolve({ label: "Archived", kept: 0 })),
  },
}));
vi.mock("./bodies", () => ({ prefetchBody: () => Promise.resolve() }));
vi.mock("./calendar.svelte", () => ({ calendar: { refresh: () => Promise.resolve(), clearContext: () => {}, setContext: () => {} } }));
vi.mock("./accounts.svelte", () => ({ visibility: { among: () => [] } }));

const { mail } = await import("./mail.svelte");
const { calendar } = await import("./calendar.svelte");
const { find } = await import("./find.svelte");

const row = (id: string, messageId = 1) => ({ accountId: 1, conversationId: id, messageId, sortAt: "2026-10-28T00:00:00Z", receivedAt: "2026-10-28T00:00:00Z", unreadCount: 0 }) as unknown as ThreadRow;
const message = (id: number, from: string, folderRole = "inbox") =>
  ({
    id, fromAddress: from, fromName: null, folderRole, subject: "Hi", to: [], cc: [], isRead: true, receivedAt: `2026-10-0${id}T00:00:00Z`,
    reply: { to: from, cc: "", subject: "RE: Hi" }, replyAll: { to: from, cc: "ana@x.com", subject: "RE: Hi" }, forward: { to: "", cc: "", subject: "FW: Hi" },
  }) as unknown as MessageRow;
const ME = "me@x.com";
const last = () => mail.current?.conversationId;

async function start(prefs: Record<string, unknown> = {}) {
  mail.boot = { accounts: [{ id: 1, provider: "microsoft", email: ME, displayName: null, signedIn: true }], preferences: { layout: "list", ...prefs } } as never;
  mail.composer = null;
  await mail.goTo("inbox");
  mail.clearChecked();
  mail.expanded = new Set();
  mail.selected = 0;
}

beforeEach(() => {
  list = ["a", "b", "c", "d"].map((id) => row(id));
  threads = { a: [message(1, "alice@x.com"), message(2, "bob@x.com")] };
  drafts = [];
  meanwhile = () => {};
  calls = [];
});

describe("which message is meant", () => {
  it("in the list, B is about the sender the row shows, not who wrote when it was last open", async () => {
    await start();
    await mail.open();
    mail.back();
    threads.a = [...threads.a, message(3, "carol@x.com")];
    list[0] = row("a", 3);
    await mail.refresh();
    await mail.toggleBlock();
    expect(calls).toContainEqual(["block", 3]);
  });

  it("nor does r in the list answer the one that was newest back then", async () => {
    await start();
    await mail.open();
    mail.back();
    threads.a = [...threads.a, message(3, "carol@x.com")];
    await mail.respond("reply");
    expect(mail.composer).toMatchObject({ referenceMessageId: 3, to: "carol@x.com" });
  });

  it("R, A and F each start as the core says", async () => {
    for (const [kind, filledIn] of [["reply", { to: "bob@x.com", cc: "", subject: "RE: Hi" }], ["replyAll", { to: "bob@x.com", cc: "ana@x.com", subject: "RE: Hi" }], ["forward", { to: "", cc: "", subject: "FW: Hi" }]] as const) {
      await start();
      await mail.open();
      await mail.respond(kind);
      expect(mail.composer).toMatchObject({ kind, referenceMessageId: 2, conversationId: "a", bcc: "", body: "", ...filledIn });
    }
  });

  it("the message answered is the one the core picks", async () => {
    threads.a = [{ ...message(1, "alice@x.com"), answerThis: true, reply: { to: "list@x.com", cc: "", subject: "RE: Hi" } }, message(2, "bob@x.com")];
    await start();
    await mail.open();
    await mail.respond("reply");
    expect(mail.composer).toMatchObject({ referenceMessageId: 1, to: "list@x.com" });
  });

  it("in the reader the reply opens at once: what you type next is for it", async () => {
    await start();
    await mail.open();
    mail.respond("reply"); // not awaited
    expect(mail.composer?.to).toBe("bob@x.com");
  });

  it("a message you were on is forgotten once you go to another mailbox", async () => {
    await start();
    await mail.open();
    mail.clickMessage(1);
    expect(mail.focusedMessage?.id).toBe(1);
    await mail.goTo("all");
    await mail.respond("reply");
    expect(mail.composer?.to).toBe("bob@x.com");
  });

  it("on your own message, B and I are about nobody", async () => {
    threads.a = [message(1, "bob@x.com"), message(2, ME, "sentitems")];
    await start();
    await mail.open();
    mail.clickMessage(2);
    await mail.toggleBlock();
    expect(calls.filter((c) => c[0] === "block")).toEqual([]);
    expect(mail.toast?.text).toBe("That message is from you");
  });

  it("a draft from Outlook is carried on only if it's to whoever wrote the message you're on", async () => {
    drafts = [{ id: 5, accountId: 1, draft: { kind: "new", referenceMessageId: null, conversationId: "a", to: "Bob <Bob@x.com>", cc: "", bcc: "", subject: "Re: Hi", body: "x", html: null, attachments: [], droppedAttachments: [] } } as unknown as SavedDraft];
    await start();
    await mail.refreshDrafts();
    await mail.open();
    mail.clickMessage(1); // Alice's
    await mail.respond("reply");
    expect(mail.composer).toMatchObject({ to: "alice@x.com", draftId: null });
    mail.composer = null;
    mail.clickMessage(2);
    await mail.respond("reply");
    expect(mail.composer).toMatchObject({ draftId: 5 });
  });

  it("with a draft only showing under it, a message you click is the one r answers", async () => {
    const draft = (id: number, ref: number) => ({ id, accountId: 1, draft: { kind: "reply", referenceMessageId: ref, conversationId: "a", to: "someone@x.com", cc: "", bcc: "", subject: "Re: Hi", body: "x", html: null, attachments: [], droppedAttachments: [] } }) as unknown as SavedDraft;
    drafts = [draft(5, 2)];
    await start();
    mail.followScreen(); // the list is on screen, as it would be
    await mail.refreshDrafts();
    await mail.open();
    mail.followScreen(); // the draft shows, without the cursor
    expect(mail.composer?.draftId).toBe(5);
    mail.clickMessage(1);
    await mail.respond("reply");
    expect(mail.composer).toMatchObject({ referenceMessageId: 1, to: "alice@x.com" });

    // Of several drafts, the one that answers it.
    mail.composer = null;
    drafts = [draft(5, 2), draft(6, 1)];
    await mail.refreshDrafts();
    await mail.respond("reply");
    expect(mail.composer).toMatchObject({ draftId: 6 });
    // Writing it, a message you open is only looked at.
    mail.composerFocused = true;
    mail.clickMessage(2);
    expect(mail.focusedMessage?.id).toBe(1);
  });

  it("images let through in a conversation aren't let through for what of it is in Junk", async () => {
    await start();
    await mail.open();
    mail.imagesFor = mail.threadFor;
    await mail.goTo("junk");
    await mail.open();
    await mail.refreshRules();
    expect(mail.loadsImages(message(3, "news@x.com", "junkemail"))).toBe(false);
    expect(mail.loadsImages(message(3, "news@x.com", "deleteditems")), "junk that was deleted").toBe(false);
    expect(mail.loadsImages(message(3, "news@x.com"))).toBe(true);
  });
});

describe("marking a view as read", () => {
  it("does nothing while the list still shows another view", async () => {
    await start();
    expect(mail.hasUnread).toBe(true);
    mail.startSearch(); // nothing typed: the inbox is still on screen
    expect(mail.hasUnread).toBe(false);
    await mail.markViewRead();
    mail.setSearch("subject:x"); // not searched for yet
    await mail.markViewRead();
    expect(calls).toEqual([]);
    await mail.refresh();
    await mail.markViewRead();
    expect(calls).toEqual([["read", null, "subject:x"]]);
  });
});

describe("where you go after archiving", () => {
  it("previous: to the nearest one above that's still there, one at a time or several", async () => {
    await start({ afterTriage: "previous" });
    mail.selected = 2;
    await mail.triage("archive");
    expect(last()).toBe("b");
    list = ["a", "b", "c", "d"].map((id) => row(id));
    await mail.refresh();
    mail.selected = 1;
    mail.extendChecked(1);
    await mail.triage("archive");
    expect(last()).toBe("a");
  });

  it("previous: stays if nothing was archived", async () => {
    await start({ afterTriage: "previous" });
    mail.selected = 2;
    await mail.triage("spam");
    expect(last()).toBe("c");
  });

  it("doesn't pull you back from where you've gone meanwhile", async () => {
    await start({ afterTriage: "previous" });
    mail.selected = 1;
    meanwhile = () => mail.move(2);
    await mail.triage("archive");
    expect(last()).toBe("d");
  });
});

describe("undo", () => {
  it("takes back what came after a send before the send itself", async () => {
    await start({ undoSendSecs: 60 });
    mail.compose({ to: "bob@x.com", subject: "Hi", body: "Hello" });
    await mail.send();
    await mail.triage("archive");
    await mail.undo();
    expect(calls.map((c) => c[0])).toEqual(["archive", "undo"]);
    await mail.undo();
    expect(calls.at(-1)).toEqual(["unsend"]);
  });
});

describe("find", () => {
  it("opens a reply that comes in meanwhile, and closing folds what was folded", async () => {
    await start();
    await mail.open();
    mail.expanded = new Set();
    find.start();
    expect([...mail.expanded]).toEqual([1, 2]);
    mail.thread = [...mail.thread, message(3, "carol@x.com")];
    find.openNew();
    expect(mail.expanded.has(3)).toBe(true);
    expect(find.loading, "its text isn't there yet").toBe(true);
    find.close();
    expect(mail.expanded.size).toBe(0);
  });
});

describe("a meeting with a conversation's people", () => {
  const accounts = [
    { id: 1, provider: "microsoft", email: ME, displayName: null, signedIn: true },
    { id: 2, provider: "microsoft", email: "support@x.com", displayName: null, signedIn: true, sharedVia: 1 },
  ];
  const guests = () => (calendar.editing as unknown as { meeting: { guests: { address: string }[] } }).meeting.guests.map((g) => g.address);
  const to = (...all: string[]) => ({ to: all.map((address) => ({ name: null, address })) });

  it("a shared mailbox's address is a guest in your own mail", async () => {
    await start();
    mail.boot = { ...mail.boot, accounts } as never;
    threads.a = [{ ...message(1, "alice@x.com"), ...to(ME) }, { ...message(2, "support@x.com"), ...to(ME, "bob@x.com") }, { ...message(3, ME), ...to("carol@x.com") }];
    await mail.startMeeting();
    expect(mail.overlay).toBe("editevent");
    expect(calendar.editing).toMatchObject({ mode: "create", accountId: 1, meeting: { subject: "Hi" } });
    expect(guests()).toEqual(["support@x.com", "bob@x.com"]);
    mail.overlay = null;
  });

  it("in its own mail it's you, and the meeting goes in the calendar of the account that opens it", async () => {
    list = [{ ...row("a"), accountId: 2 }];
    await start();
    mail.boot = { ...mail.boot, accounts } as never;
    threads.a = [{ ...message(1, "alice@x.com"), ...to("support@x.com", "bob@x.com") }, { ...message(2, "support@x.com"), ...to("alice@x.com") }];
    await mail.startMeeting();
    expect(calendar.editing).toMatchObject({ accountId: 1 });
    expect(guests()).toEqual(["alice@x.com", "bob@x.com"]);
    mail.overlay = null;
  });
});
