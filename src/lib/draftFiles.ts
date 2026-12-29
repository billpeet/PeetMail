// The files of a draft that's open here while it's changed in Outlook or Gmail.
import type { DraftFile } from "./api";

/** What an open draft's files (`mine`) become now that its saved copy has `now` and had `had`
 * when it was last the same: what was attached elsewhere is added, what was taken out there
 * goes, and what you did meanwhile stays done. Pictures go with the text, which stays yours. */
export function mergeFiles(mine: DraftFile[], had: DraftFile[], now: DraftFile[]): { files: DraftFile[]; came: DraftFile[] } | null {
  const has = (list: DraftFile[], f: DraftFile) => list.some((x) => x.id === f.id);
  const came = now.filter((f) => !f.contentId && !has(had, f) && !has(mine, f));
  const files = mine.filter((f) => f.contentId || !has(had, f) || has(now, f));
  return came.length || files.length < mine.length ? { files: [...files, ...came], came } : null;
}
