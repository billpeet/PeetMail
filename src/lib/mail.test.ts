import { describe, expect, it, vi } from "vitest";

// The list query is held open so the test can move the selection while it's in flight.
let resolveRows: (rows: unknown[]) => void = () => {};
const removed: number[] = [];
const saved: { id: number | null; draft: Record<string, unknown> & { body: string } }[] = [];
const deleted: number[] = [];
/** Drafts deleted without their files. */
const keptFiles: number[] = [];
/** A save doesn't answer until this has. */
let slowSave: Promise<void> = Promise.resolve();
const sentInputs: { draftId?: number | null; had?: number[] | null }[] = [];
/** The files each save says the draft had. */
const hads: (number[] | null)[] = [];
let takenBack: unknown = null;
/** An emptied draft stays, as a file was attached to it elsewhere. */
let staysFor = false;
let splits: unknown[] = [];
/** The split of each list asked for. */
const listed: (number | null)[] = [];
let listDrafts: () => Promise<unknown[]> = () => Promise.resolve([]);
vi.mock("./api", () => ({
  api: {
    listSplits: () => Promise.resolve(splits),
    listThreads: (_mailbox: unknown, _query: string, split: number | null) => (listed.push(split), new Promise((r) => (resolveRows = r))),
    listSnoozed: () => Promise.resolve([]),
    getThread: (_account: number, id: string) => Promise.resolve([{ id: 1, subject: id }]),
    recordOpen: () => Promise.resolve(),
    fetchConversation: () => Promise.resolve(null),
    recentOpens: () => Promise.resolve([]),
    removeDraftFiles: (ids: number[]) => (removed.push(...ids), Promise.resolve()),
    sendMessage: (input: { draftId?: number | null }) => (sentInputs.push(input), Promise.resolve({ id: 1, sendAt: new Date().toISOString(), scheduled: false })),
    cancelSend: () => Promise.resolve(takenBack),
    saveDraft: (id: number | null, _account: number, draft: never, had: number[] | null) => (saved.push({ id, draft }), hads.push(had), slowSave.then(() => id ?? 100 + saved.length)),
    deleteDraft: (id: number) => (deleted.push(id), Promise.resolve(true)),
    dropEmptyDraft: (id: number, had: number[] | null) => (hads.push(had), staysFor ? Promise.resolve(false) : (deleted.push(id), keptFiles.push(id), Promise.resolve(true))),
    listDrafts: () => listDrafts(),
    scheduledSends: () => Promise.resolve([]),
  },
}));
vi.mock("./bodies", () => ({ prefetchBody: () => Promise.resolve() }));
vi.mock("./calendar.svelte", () => ({ calendar: { refresh: () => Promise.resolve(), clearContext: () => {} } }));
vi.mock("./accounts.svelte", () => ({ visibility: { among: () => [] } }));

const { mail, worthKeeping, withDraftRows } = await import("./mail.svelte");
type ComposerState = import("./mail.svelte").ComposerState;

const row = (id: string) => ({ accountId: 1, conversationId: id, sortAt: "2026-10-28T00:00:00Z", messageId: 1 }) as never;

describe("shared mailboxes", () => {
  it("write from their address, but aren't where new mail and events start", () => {
    const account = (id: number, email: string, sharedVia: number | null) => ({ id, provider: "microsoft", email, displayName: null, signedIn: true, sharedVia });
    // A lower id than its own account's: ids are used again.
    mail.boot = { accounts: [account(1, "support@b.c", 2), account(2, "a@b.c", null)], preferences: {} } as never;
    expect(mail.accounts.map((a) => a.id)).toEqual([1, 2]);
    expect(mail.ownAccounts.map((a) => a.id)).toEqual([2]);
    expect(mail.account?.email).toBe("a@b.c");
    expect(mail.ownerOf(1)?.id).toBe(2);
    expect(mail.ownerOf(2)?.id).toBe(2);
    expect(mail.isMe("Support@b.c", 1)).toBe(true);
    expect(mail.isMe("Support@b.c", 2), "in your own mail it's whoever wrote from it").toBe(false);
    expect(mail.isMe("A@b.c", 1)).toBe(true);
    mail.rules = { blocked: ["ann@x.com"], blockedIn: [{ accountId: 1, address: "sam@x.com" }], images: [], muted: [] };
    expect([mail.isBlocked("Ann@x.com", 2), mail.isBlocked("ann@x.com", 1), mail.isBlocked("sam@x.com", 2), mail.isBlocked("Sam@x.com", 1)]).toEqual([true, false, false, true]);
    mail.rules = { blocked: [], blockedIn: [], images: [], muted: [] };
  });
});

describe("list refresh", () => {
  it("stays on its tab when a shared mailbox's comes or goes before it, and is back on Inbox when its own goes", async () => {
    const tab = (id: string) => ({ id, name: id, query: `account:${id}`, builtin: false, count: 0, unread: 0 });
    const inbox = { name: "Inbox", query: "", builtin: true, count: 0, unread: 0 };
    mail.boot = { accounts: [{ id: 1, provider: "microsoft", email: "a@b.c", displayName: null, signedIn: true }], preferences: {} } as never;
    mail.splits = [inbox, tab("other")] as never;
    mail.splitIndex = 1;
    for (const [now, at] of [[[inbox, tab("support"), tab("other")], 2], [[inbox, tab("other")], 1], [[inbox, tab("support")], 0]] as const) {
      splits = [...now];
      listed.length = 0;
      mail.view = "reader";
      const done = mail.refresh();
      resolveRows([row("another tab's")]);
      await vi.waitFor(() => expect(listed).toHaveLength(2));
      resolveRows([row("its own")]);
      await done;
      expect([mail.splitIndex, listed.at(-1), mail.current?.conversationId]).toEqual([at, at, "its own"]);
      expect(mail.view, "what was open went with its tab").toBe(at ? "reader" : "list");
    }
    splits = [];
    mail.splits = [];
  });

  it("keeps a selection moved while the refresh was in flight", async () => {
    mail.boot = { accounts: [{ id: 1, provider: "microsoft", email: "a@b.c", displayName: null, signedIn: true }], preferences: {} } as never;
    mail.threads = [row("a"), row("b"), row("c"), row("d")];
    mail.selected = 0;

    // A background sync refreshes the list...
    const done = mail.refresh();
    // ...while j j moves the cursor to "c".
    mail.selected = 2;
    // New mail arrived at the top, so "c" is now one row further down.
    resolveRows([row("new"), row("a"), row("b"), row("c"), row("d")]);
    await done;

    expect(mail.current?.conversationId).toBe("c");
  });
});

describe("drafts", () => {
  const file = (id: number) => ({ id, name: `f${id}.txt`, mime: "text/plain", size: 1 });
  const composer = (over: Partial<ComposerState> = {}): ComposerState => ({
    accountId: 1, kind: "new", referenceMessageId: null, conversationId: null,
    to: "", cc: "", bcc: "", subject: "", body: "", html: "", attachments: [], droppedAttachments: [], draftId: null, ...over,
  });
  const settle = () => new Promise((r) => setTimeout(r, 0));
  const reset = () => {
    hads.length = 0;
    removed.length = 0;
    saved.length = 0;
    deleted.length = 0;
    keptFiles.length = 0;
  };

  const stored = (attachments: unknown[], over = {}) => [{ id: 7, accountId: 1, updatedAt: "", draft: { ...composer(), attachments, ...over } }];
  const later = async () => {
    await mail.refreshDrafts();
    await settle();
  };

  it("a file attached elsewhere shows in the open draft, and a save says which files it knew", async () => {
    reset();
    mail.composer = null;
    listDrafts = () => Promise.resolve(stored([file(1), file(2)], { subject: "Hi" }));
    mail.openDraft(stored([file(1)], { subject: "Hi" })[0] as never);
    const c = mail.composer!;
    c.body = "typed before the list came";
    mail.autosave(c);
    await settle();
    expect(hads).toEqual([[1]]);
    await later();
    expect(c.attachments.map((f) => f.id)).toEqual([1, 2]);
    c.body = "typed after";
    mail.autosave(c);
    await settle();
    expect(hads[1]).toEqual([1, 2]);
    await mail.discardComposer();
    listDrafts = () => Promise.resolve([]);
  });

  it("the only file taken out elsewhere doesn't delete the draft: what's there now shows", async () => {
    reset();
    mail.composer = null;
    mail.openDraft(stored([file(1)])[0] as never);
    listDrafts = () => Promise.resolve(stored([], { body: "Written in Outlook" }));
    await later();
    expect((mail.composer as ComposerState | null)?.body).toBe("Written in Outlook");
    mail.autosave(mail.composer!);
    await settle();
    expect([saved, deleted]).toEqual([[], []]);
    await mail.discardComposer();
    listDrafts = () => Promise.resolve([]);
  });

  it("a draft emptied here stays for a file attached elsewhere, which then shows", async () => {
    reset();
    mail.composer = null;
    mail.openDraft(stored([file(1)])[0] as never);
    listDrafts = () => Promise.resolve(stored([file(2)]));
    staysFor = true;
    mail.composer!.attachments = [];
    mail.autosave(mail.composer!);
    await settle();
    await settle();
    staysFor = false;
    expect(hads).toEqual([[1]]);
    const c = mail.composer as ComposerState | null;
    expect([c?.draftId, c?.attachments.map((f) => f.id)]).toEqual([7, [2]]);
    await mail.discardComposer();
    listDrafts = () => Promise.resolve([]);
  });

  it("a file that came while a save was on its way can be taken out again", async () => {
    reset();
    mail.composer = null;
    listDrafts = () => Promise.resolve(stored([file(1), file(2)], { subject: "Hi" }));
    mail.openDraft(stored([file(1)], { subject: "Hi" })[0] as never);
    const c = mail.composer!;
    let saves: () => void = () => {};
    slowSave = new Promise((r) => (saves = r));
    c.body = "typed";
    mail.autosave(c);
    await later(); // file 2 shows before the save answers
    expect(c.attachments.map((f) => f.id)).toEqual([1, 2]);
    saves();
    await settle();
    await settle();
    c.attachments = c.attachments.filter((f) => f.id !== 2);
    mail.autosave(c);
    await settle();
    expect(hads.at(-1)).toEqual([1, 2]);
    expect(saved.at(-1)!.draft.attachments).toHaveLength(1);
    slowSave = Promise.resolve();
    await mail.discardComposer();
    listDrafts = () => Promise.resolve([]);
  });

  it("the composer isn't replaced while a file is on its way into it", async () => {
    reset();
    mail.composer = null;
    mail.openDraft(stored([file(1)])[0] as never);
    const c = mail.composer!;
    listDrafts = () => Promise.resolve(stored([], { body: "Written in Outlook" }));
    mail.pendingFiles = 1;
    await later();
    expect(mail.composer).toBe(c);
    mail.pendingFiles = 0;
    await mail.discardComposer();
    listDrafts = () => Promise.resolve([]);
  });

  it("a send taken back still notices a file attached elsewhere", async () => {
    reset();
    mail.composer = null;
    takenBack = { accountId: 1, draft: { kind: "new", to: ["a@b.c"], cc: [], subject: "Hi", body: "x", html: "", attachments: [file(1)], draftId: 7 } };
    listDrafts = () => Promise.resolve(stored([file(1), file(2)], { subject: "Hi" }));
    await mail.unsend(1);
    await later();
    expect((mail.composer as ComposerState | null)?.attachments.map((f) => f.id)).toEqual([1, 2]);
    await mail.discardComposer();
    listDrafts = () => Promise.resolve([]);
  });

  it("keeps only what you wrote or attached; a reply's own To and subject don't count", () => {
    expect(worthKeeping(composer())).toBe(false);
    expect(worthKeeping(composer({ subject: "Hi" }))).toBe(true);
    expect(worthKeeping(composer({ kind: "reply", to: "a@b.c", subject: "RE: x" }))).toBe(false);
    expect(worthKeeping(composer({ kind: "reply", body: "ok" }))).toBe(true);
    expect(worthKeeping(composer({ kind: "reply", attachments: [file(1)] }))).toBe(true);
    expect(worthKeeping(composer({ kind: "forward", to: "a@b.c" }))).toBe(true);
  });

  it("closing a composer with something in it saves it as a draft, files and all", async () => {
    reset();
    mail.composer = composer({ to: "p@x.com", body: "half a thought", attachments: [file(1)] });
    mail.composer = null;
    await settle();
    expect(saved).toHaveLength(1);
    expect(saved[0].draft.body).toBe("half a thought");
    expect(removed).toEqual([]);
  });

  it("an older list that arrives late doesn't replace a newer one", async () => {
    const answers: ((rows: unknown[]) => void)[] = [];
    listDrafts = () => new Promise((r) => answers.push(r));
    const older = mail.refreshDrafts();
    const newer = mail.refreshDrafts();
    answers[1]([{ id: 5, accountId: 1, updatedAt: "2026-10-28T00:00:00Z", draft: composer({ to: "p@x.com" }) }]);
    await newer;
    answers[0]([]);
    await older;
    listDrafts = () => Promise.resolve([]);
    expect(mail.drafts.map((d) => d.id)).toEqual([5]);
    await mail.refreshDrafts();
  });

  it("sent twice before the first is through, it goes once", async () => {
    reset();
    const before = sentInputs.length;
    mail.composer = composer({ to: "p@x.com", body: "once" });
    await Promise.all([mail.send(), mail.send()]);
    expect(sentInputs.length).toBe(before + 1);
  });

  it("closing an empty one leaves nothing behind", async () => {
    reset();
    mail.composer = composer({ kind: "reply", to: "a@b.c", subject: "RE: x" });
    mail.composer = null;
    await settle();
    expect(saved).toEqual([]);
  });

  it("emptied after it was saved, its draft goes", async () => {
    reset();
    mail.composer = composer({ draftId: 9 });
    mail.composer = null;
    await settle();
    expect(deleted).toEqual([9]);
  });

  it("a picture taken out of the text is kept while the composer is open, and isn't sent", async () => {
    reset();
    const picture = { ...file(3), contentId: "a@peetmail" };
    const c = composer({ kind: "reply", html: "<p></p>", draftId: 11, attachments: [picture] });
    mail.composer = c;
    mail.autosave(mail.composer!); // nothing left in it
    await settle();
    expect([deleted, keptFiles, removed]).toEqual([[11], [11], []]);
    Object.assign(mail.composer!, { to: "p@x.com", html: "<p>ok</p>", body: "ok" });
    await mail.send();
    expect(sentInputs.at(-1)).toMatchObject({ attachments: [] });

    // Closed instead: it goes.
    reset();
    mail.composer = composer({ kind: "reply", html: "<p></p>", attachments: [picture] });
    mail.composer = null;
    await settle();
    expect(removed).toEqual([3]);
  });

  it("discarding removes the draft and its files", async () => {
    reset();
    mail.composer = composer({ body: "no", draftId: 4, attachments: [file(2)] });
    await mail.discardComposer();
    expect(mail.composer).toBeNull();
    expect(deleted).toEqual([4]);
    expect(removed).toEqual([2]);
    expect(saved).toEqual([]);
  });

  it("thrown away while it's being saved for the first time, its conversation doesn't open it again", async () => {
    reset();
    const answer = { kind: "reply" as const, conversationId: "a", to: "p@x.com", body: "never mind" };
    mail.threads = [row("a")];
    mail.selected = 0;
    mail.view = "reader";
    mail.threadFor = "a";
    mail.threadAccount = 1;
    let answerSave = () => {};
    slowSave = new Promise((r) => (answerSave = r));
    // The list has the draft from its save until it's deleted.
    listDrafts = () => Promise.resolve(deleted.includes(101) ? [] : [{ id: 101, accountId: 1, updatedAt: "2026-10-28T00:00:00Z", draft: composer(answer) }]);
    mail.composer = composer(answer);
    mail.autosave(mail.composer!);
    await settle();
    const gone = mail.discardComposer();
    // Saved, but the composer doesn't know its draft yet.
    await mail.refreshDrafts();
    mail.followScreen();
    expect(mail.composer).toBeNull();
    answerSave();
    for (let i = 0; i < 10; i++) {
      await Promise.resolve();
      await mail.refreshDrafts(); // the backend says so after each save
      mail.followScreen();
      expect(mail.composer).toBeNull();
    }
    await gone;
    await settle();
    mail.followScreen();
    expect(mail.composer).toBeNull();
    expect(deleted).toEqual([101]);
    slowSave = Promise.resolve();
    listDrafts = () => Promise.resolve([]);
    mail.view = "list";
    mail.threadFor = null;
  });

  it("sending hands the files to the outbox and removes the draft, without saving it again", async () => {
    reset();
    const c = composer({ to: "p@x.com", body: "go", draftId: 7, attachments: [file(5)] });
    mail.composer = c;
    mail.autosave(mail.composer!);
    await mail.send();
    mail.autosave(c); // a save scheduled before the send fires late
    await settle();
    expect(mail.composer).toBeNull();
    expect(sentInputs.at(-1)?.draftId).toBe(7);
    expect(removed).toEqual([]);
    expect(saved).toEqual([]); // not even the one queued just before: the send removes the draft
  });

  it("sent or thrown away, its conversation doesn't open it again from the list as it was", async () => {
    for (const done of [() => mail.send(), () => mail.discardComposer()]) {
      reset();
      const answer = { kind: "reply" as const, conversationId: "a", to: "p@x.com" };
      const stale = [{ id: 17, accountId: 1, updatedAt: "2026-10-28T00:00:00Z", draft: composer({ ...answer, body: "old" }) }] as never;
      mail.threads = [row("a")];
      mail.selected = 0;
      mail.view = "reader";
      mail.threadFor = "a";
      mail.threadAccount = 1;
      mail.composer = composer({ ...answer, body: "final", draftId: 17 });
      mail.drafts = stale;
      // A list asked for just before still has it, and arrives after.
      let late: (list: unknown[]) => void = () => {};
      listDrafts = () => new Promise((r) => (late = r));
      const refreshing = mail.refreshDrafts();
      const lists: ((list: unknown[]) => void)[] = [];
      listDrafts = () => new Promise((r) => lists.push(r));
      await done();
      mail.followScreen();
      expect(mail.composer).toBeNull();
      late(stale);
      await refreshing;
      mail.followScreen();
      expect(mail.composer).toBeNull();
      lists.forEach((r) => r([]));
      await settle();
      listDrafts = () => Promise.resolve([]);
      mail.view = "list";
      mail.threadFor = null;
    }
  });
});

it("a conversation from Recent Opens isn't in the mailbox behind it, so e and # do what they do in the inbox", () => {
  const { mailbox } = mail;
  for (const [box, action, there] of [["snoozed", "archive", "archiveSnoozed"], ["done", "archive", "moveToInbox"], ["trash", "trash", "moveToInbox"], ["junk", "spam", "notSpam"]] as const) {
    mail.mailbox = box;
    mail.pinned = null;
    expect(mail.triageFor(action)).toBe(there);
    mail.pinned = row("elsewhere");
    expect(mail.triageFor(action)).toBe(action);
  }
  mail.pinned = null;
  mail.mailbox = mailbox;
});

it("opened from Recent Opens during a search in Snoozed, a conversation found by it isn't taken for a snoozed one", async () => {
  mail.mailbox = "snoozed";
  mail.search = "plans";
  mail.threads = [row("found")];
  await mail.openRecent(row("found"));
  expect(mail.pinned).not.toBeNull();
  expect(mail.triageFor("archive")).toBe("archive");
  mail.back();
  mail.mailbox = "inbox";
});

it("back from the calendar, the reading pane shows the list's conversation, not one opened from Recent Opens", async () => {
  const { boot } = mail;
  mail.boot = { ...(boot as object), preferences: { layout: "preview" } } as never;
  mail.threads = [row("listed")];
  mail.selected = 0;
  for (const back of [() => mail.showMail(), () => mail.back()]) {
    await mail.openRecent(row("elsewhere"));
    expect(mail.threadFor).toBe("elsewhere");
    mail.view = "calendar";
    back();
    await vi.waitFor(() => expect(mail.threadFor).toBe("listed"));
  }
  mail.boot = boot;
  mail.view = "list";
  mail.threadFor = null;
});

it("a reply stays with its mailbox when the same conversation is opened in another", async () => {
  const at = (accountId: number) => ({ ...(row("both") as object), accountId }) as never;
  mail.threads = [at(1), at(2)];
  mail.selected = 0;
  await mail.open();
  mail.composer = {
    accountId: 1, kind: "reply", referenceMessageId: 1, conversationId: "both",
    to: "p@x.com", cc: "", bcc: "", subject: "RE: both", body: "from me", html: "", attachments: [], droppedAttachments: [], draftId: null,
  };
  mail.followScreen();
  expect(mail.composerInline).toBe(true);
  mail.selected = 1;
  expect(mail.composerInline, "before it has loaded").toBe(false);
  await mail.open();
  expect(mail.composerInline).toBe(false);
  mail.followScreen();
  expect(mail.composer).toBeNull();
  mail.view = "list";
  mail.threadFor = null;
  mail.threads = [];
});

describe("sending", () => {
  const composer = (subject: string) => ({
    accountId: 1, kind: "new" as const, referenceMessageId: null, conversationId: null,
    to: "p@x.com", cc: "", bcc: "", subject, body: "b", html: "", attachments: [], droppedAttachments: [], draftId: null,
  });

  it("waits while a file is still on its way", async () => {
    const before = sentInputs.length;
    mail.composer = composer("with a file coming");
    mail.pendingFiles = 1;
    await mail.send();
    expect(sentInputs.length).toBe(before);
    expect(mail.composer?.subject).toBe("with a file coming");
    mail.pendingFiles = 0;
    await mail.send();
    expect(sentInputs.length).toBe(before + 1);
  });

  it("closes only the composer it sent, not one opened while it was on its way", async () => {
    mail.composer = composer("first");
    const sending = mail.send();
    mail.composer = composer("second"); // opened before the send came back
    await sending;
    expect(mail.composer?.subject).toBe("second");
    mail.composer = null;
  });
});

describe("drafts in the Inbox", () => {
  const conv = (id: string, at: string) => ({ accountId: 1, conversationId: id, sortAt: at, messageId: 1 }) as never;
  const draft = (id: number, at: string, conversationId: string | null = null) =>
    ({ id, accountId: 1, updatedAt: at, draft: { kind: "new", conversationId, to: "p@x.com", bcc: "", subject: `d${id}`, body: "", attachments: [] } }) as never;

  it("puts new drafts among the conversations by time; replies stay with their conversation", () => {
    const rows = withDraftRows(
      [conv("a", "2026-10-29T10:00:00Z"), conv("b", "2026-10-29T08:00:00Z")],
      [draft(1, "2026-10-29T09:00:00.000Z"), draft(2, "2026-10-29T11:00:00.000Z"), draft(3, "2026-10-29T09:30:00Z", "b")],
      true,
    );
    expect(rows.map((r: { conversationId: string }) => r.conversationId)).toEqual(["draft:2", "a", "draft:1", "b"]);
  });

  it("holds back drafts older than what's loaded until the rest loads", () => {
    const rows = withDraftRows([conv("a", "2026-10-29T10:00:00Z")], [draft(1, "2026-10-01T00:00:00Z")], false);
    expect(rows).toHaveLength(1);
  });

  it("re-merging drops the old draft rows first", () => {
    const once = withDraftRows([conv("a", "2026-10-29T10:00:00Z")], [draft(1, "2026-10-29T11:00:00Z")], true);
    expect(withDraftRows(once, [], true).map((r: { conversationId: string }) => r.conversationId)).toEqual(["a"]);
  });
});

it("a reply that's discarded elsewhere closes, unless you're in it or it has something of yours", async () => {
  const lists = (drafts: unknown[]) => ((listDrafts = () => Promise.resolve(drafts)), mail.refreshDrafts());
  const draft = {
    kind: "reply", referenceMessageId: 1, conversationId: "both",
    to: "p@x.com", cc: "", bcc: "", subject: "RE: both", body: "as it was", html: "", attachments: [], droppedAttachments: [], remindAt: null,
  };
  const reply = { id: 7, accountId: 1, updatedAt: "", draft } as never;
  mail.threads = [{ ...(row("both") as object), accountId: 1 } as never];
  mail.selected = 0;
  await mail.open();
  const said = () => (mail.composer as ComposerState | null)?.body ?? null;
  /** What's in the composer once the draft has gone. */
  const left = async (focused: boolean, typed: string) => {
    mail.composer = null;
    await lists([reply]);
    mail.openDraft(reply);
    expect(mail.composerInline).toBe(true);
    mail.composerFocused = focused;
    if (typed) mail.composer!.body = typed;
    saved.length = 0;
    await lists([]);
    const body = said();
    mail.composerFocused = false;
    mail.followScreen();
    return [body, said()];
  };
  expect(await left(false, "")).toEqual([null, null]);
  expect([saved, deleted.includes(7)]).toEqual([[], false]);
  expect(await left(true, "")).toEqual(["as it was", "as it was"]);
  // The draft it was saved as has gone, so closing it saves another, also with nothing typed since.
  saved.length = 0;
  mail.composer = null;
  await vi.waitFor(() => expect(saved.length).toBe(1));
  expect(await left(false, "and more")).toEqual(["and more", "and more"]);
  // Changed there instead: it shows that, unless you're in it or it has something of yours.
  const changed = async (focused: boolean, typed: string) => {
    mail.composer = null;
    await lists([reply]);
    mail.openDraft(reply);
    mail.composerFocused = focused;
    if (typed) mail.composer!.body = typed;
    await lists([{ ...(reply as object), draft: { ...draft, body: "as it is now", html: "<p>as it is now</p>" } }]);
    mail.composerFocused = false;
    return said();
  };
  expect([await changed(false, ""), await changed(true, ""), await changed(false, "and more")]).toEqual(["as it is now", "as it was", "and more"]);
  // A list from before it was first saved doesn't have it either, and it hasn't gone.
  mail.composer = null;
  await lists([]);
  mail.openDraft(reply);
  await lists([]);
  expect(mail.composer).not.toBeNull();
  mail.composer = null;
  mail.view = "list";
  mail.threadFor = null;
  mail.threads = [];
});
