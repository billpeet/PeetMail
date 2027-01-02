// Picking a mail folder or Gmail label: to open one (g l), or to move mail to it or label it
// (l). Folders are Outlook's custom ones; Inbox and Archive (Done) are offered as places to
// move to as well.

import type { MailFolder } from "./api";
import { score as fuzzyScore } from "./fuzzy";

/** What a folder is called here: Archive's view is Done. */
export function folderLabel(f: MailFolder): string {
  return f.role === "inbox" ? "Inbox" : f.role === "archive" ? "Done" : f.name;
}

/** Tells a folder or label from any other: each kind has ids of its own. */
export const folderKey = (f: MailFolder): string => `${f.label ? "label" : "folder"}:${f.id}`;

/** A label's or folder's name with what it's inside, as Gmail writes it: "Clients/Acme". */
export const fullName = (f: MailFolder): string => [...(f.parentPath ? f.parentPath.split(" / ") : []), f.name].join("/");

/**
 * The name `l` offers to make a label of: what's typed, unless there's one called that, give or
 * take capitals and spaces around each "/".
 */
export function newLabelName(labels: MailFolder[], query: string): string | null {
  const name = query.split("/").map((p) => p.trim()).filter(Boolean).join("/");
  return name && !labels.some((l) => fullName(l).toLowerCase() === name.toLowerCase()) ? name : null;
}

/** The folders matching what's typed, best first (in the order given until something is). */
export function matchFolders(folders: MailFolder[], query: string): MailFolder[] {
  const q = query.trim();
  if (!q) return folders;
  // The name counts for more than the folders it's inside.
  const score = (f: MailFolder) => {
    const name = fuzzyScore(folderLabel(f), q);
    const path = f.parentPath ? Math.max(fuzzyScore(`${f.parentPath} / ${folderLabel(f)}`, q), fuzzyScore(fullName(f), q)) : 0;
    return Math.max(name && name + 50, path);
  };
  return folders
    .map((f) => ({ f, s: score(f) }))
    .filter((r) => r.s > 0)
    .sort((a, z) => z.s - a.s)
    .map((r) => r.f);
}
