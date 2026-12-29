// Picking a mail folder: to open one (g l) or move mail to one (l). Folders are Outlook's
// custom ones; Inbox and Archive (Done) are offered as places to move to as well.

import type { MailFolder } from "./api";
import { score as fuzzyScore } from "./fuzzy";

/** What a folder is called here: Archive's view is Done. */
export function folderLabel(f: MailFolder): string {
  return f.role === "inbox" ? "Inbox" : f.role === "archive" ? "Done" : f.name;
}

/** The folders matching what's typed, best first (in the order given until something is). */
export function matchFolders(folders: MailFolder[], query: string): MailFolder[] {
  const q = query.trim();
  if (!q) return folders;
  // The name counts for more than the folders it's inside.
  const score = (f: MailFolder) => {
    const name = fuzzyScore(folderLabel(f), q);
    const path = f.parentPath ? fuzzyScore(`${f.parentPath} / ${folderLabel(f)}`, q) : 0;
    return Math.max(name && name + 50, path);
  };
  return folders
    .map((f) => ({ f, s: score(f) }))
    .filter((r) => r.s > 0)
    .sort((a, z) => z.s - a.s)
    .map((r) => r.f);
}
