import { beforeEach, describe, expect, it, vi } from "vitest";
import type { MailFolder, ThreadRow } from "./api";

const folder = (id: number, accountId: number, name: string, role: string | null = null): MailFolder => ({ id, accountId, name, parentPath: "", role, unread: 0 });
const thread = (id: number, accountId: number) => ({ accountId, conversationId: `c${id}`, messageId: id, sortAt: `2026-10-0${id}T10:00:00.000Z`, unreadCount: 0, isFlagged: false }) as ThreadRow;

const h = vi.hoisted(() => ({ folders: [] as unknown[], moves: [] as unknown[][], lists: [] as unknown[][] }));
vi.mock("./api", () => ({
  api: {
    listSplits: () => Promise.resolve([{ name: "Inbox", query: "", builtin: true, count: 0, unread: 0 }]),
    recentOpens: () => Promise.resolve([]),
    listDrafts: () => Promise.resolve([]),
    listMailFolders: () => Promise.resolve(h.folders),
    listThreads: (...args: unknown[]) => (h.lists.push(args), Promise.resolve([])),
    moveThreads: (...args: unknown[]) => (h.moves.push(args), Promise.resolve({ label: "Moved to Clients", changed: 1 })),
  },
}));
vi.mock("./bodies", () => ({ prefetchBody: () => Promise.resolve() }));
vi.mock("./calendar.svelte", () => ({ calendar: { refresh: () => Promise.resolve(), clearContext: () => {} } }));
vi.mock("./accounts.svelte", () => ({ visibility: { among: () => [] } }));

const { mail } = await import("./mail.svelte");
const names = (list: MailFolder[]) => list.map((f) => f.name);

beforeEach(async () => {
  mail.boot = { accounts: [{ id: 1, provider: "microsoft", email: "a@b.c", signedIn: true }, { id: 2, provider: "microsoft", email: "d@e.f", signedIn: true }], preferences: {} } as never;
  h.folders = [folder(1, 1, "Inbox", "inbox"), folder(2, 1, "Archive", "archive"), folder(3, 1, "Clients"), folder(4, 1, "Old"), folder(5, 2, "Theirs")];
  h.moves.length = h.lists.length = 0;
  mail.overlay = null;
  mail.clearChecked();
  await mail.goTo("inbox");
  await mail.refreshFolders();
  mail.threads = [thread(1, 1), thread(2, 1), thread(3, 2)];
  mail.selected = 0;
});

describe("moving to a folder", () => {
  it("offers the conversation's own account's folders, but not where it is", async () => {
    mail.startMove();
    expect(mail.overlay).toBe("move");
    expect(names(mail.moveChoices)).toEqual(["Archive", "Clients", "Old"]);

    await mail.goTo("folder", 3);
    mail.threads = [thread(1, 1)];
    mail.startMove();
    expect(names(mail.moveChoices)).toEqual(["Inbox", "Archive", "Old"]);
    await mail.goTo("done");
    mail.threads = [thread(1, 1)];
    mail.startMove();
    expect(names(mail.moveChoices)).toEqual(["Inbox", "Clients", "Old"]);
  });

  it("offers the list behind a conversation from Recent Opens, which isn't in it", async () => {
    mail.pinned = thread(9, 1);
    mail.startMove();
    expect(names(mail.moveChoices)).toEqual(["Inbox", "Archive", "Clients", "Old"]);
  });

  it("won't move a selection from two accounts at once", () => {
    mail.checkRangeTo(2);
    mail.startMove();
    expect(mail.overlay).toBeNull();
    expect(mail.toast?.text).toContain("one account");
  });

  it("says where it was picked from only in Trash and Junk", async () => {
    mail.startMove();
    await mail.moveTo(mail.folders[2]);
    expect(h.moves).toEqual([[[{ accountId: 1, conversationId: "c1" }], 3, null]]);
    await mail.goTo("trash");
    mail.threads = [thread(1, 1)];
    mail.startMove();
    await mail.moveTo(mail.folders[2]);
    expect(h.moves[1]).toEqual([[{ accountId: 1, conversationId: "c1" }], 3, "trash"]);
  });
});

describe("an event over a message being written", () => {
  it("has the keyboard, so Ctrl+Enter can't send what's underneath", () => {
    mail.compose({ subject: "Unfinished" });
    expect(mail.composerActive).toBe(true);
    for (const overlay of ["event", "editevent", "docs", "settings"] as const) {
      mail.overlay = overlay;
      expect(mail.composerActive).toBe(false);
    }
    mail.overlay = null;
    expect(mail.composerActive).toBe(true);
    mail.composer = null;
  });
});

describe("an open folder", () => {
  it("lists just that folder, under its name, and nothing else once left", async () => {
    await mail.openFolder(mail.folders[2]);
    expect(mail.title).toBe("Clients");
    expect(h.lists.at(-1)?.at(-1)).toBe(3);
    await mail.goTo("sent");
    expect(mail.title).toBe("Sent");
    expect(h.lists.at(-1)?.[0]).toBe("sent");
    expect(h.lists.at(-1)?.at(-1) ?? null).toBeNull();
  });

  it("gives way to the inbox when the folder is deleted", async () => {
    await mail.openFolder(mail.folders[2]);
    h.folders = h.folders.filter((f) => (f as MailFolder).id !== 3);
    await mail.refreshFolders();
    expect(mail.mailbox).toBe("inbox");
    expect(mail.view).toBe("list");
  });

  it("leaves the calendar up when the folder behind it is deleted", async () => {
    await mail.openFolder(mail.folders[2]);
    mail.view = "calendar";
    h.folders = h.folders.filter((f) => (f as MailFolder).id !== 3);
    await mail.refreshFolders();
    expect(mail.mailbox).toBe("inbox");
    expect(mail.view).toBe("calendar");
  });
});
