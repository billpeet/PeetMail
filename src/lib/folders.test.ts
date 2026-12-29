import { describe, expect, it } from "vitest";
import type { MailFolder } from "./api";
import { folderLabel, matchFolders } from "./folders";
import { score as fuzzyScore } from "./fuzzy";

const folder = (id: number, name: string, parentPath = "", role: string | null = null): MailFolder => ({ id, accountId: 1, name, parentPath, role, unread: 0 });
const names = (list: MailFolder[]) => list.map(folderLabel);

const all = [folder(1, "Posteingang", "", "inbox"), folder(2, "Archiv", "", "archive"), folder(3, "Clients"), folder(4, "Acme", "Clients"), folder(5, "Travel", "Inbox / Personal")];

describe("matchFolders", () => {
  it("keeps the order until something is typed", () => {
    expect(names(matchFolders(all, "  "))).toEqual(["Inbox", "Done", "Clients", "Acme", "Travel"]);
  });

  it("finds a folder by its name first, then by what it's in", () => {
    expect(names(matchFolders(all, "cli"))).toEqual(["Clients", "Acme"]);
    expect(names(matchFolders(all, "clac"))).toEqual(["Acme"]);
    expect(names(matchFolders(all, "personal"))).toEqual(["Travel"]);
    expect(matchFolders(all, "zzz")).toEqual([]);
  });

  it("knows Inbox and Done by the names PeetMail uses, whatever the server calls them", () => {
    expect(names(matchFolders(all, "done"))).toEqual(["Done"]);
    expect(names(matchFolders(all, "inbox"))[0]).toBe("Inbox");
  });
});

describe("fuzzyScore", () => {
  it("wants the letters in order and prefers tight matches at the start", () => {
    expect(fuzzyScore("Archive", "vra")).toBe(0);
    expect(fuzzyScore("Archive", "arch")).toBeGreaterThan(fuzzyScore("Search archive", "arch"));
    expect(fuzzyScore("Archive", "arv")).toBeGreaterThan(0);
  });

  it("still matches when the letters are far apart", () => {
    expect(fuzzyScore(`a${"x".repeat(200)}b`, "ab")).toBeGreaterThan(0);
  });
});
