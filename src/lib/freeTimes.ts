// When a meeting's people are free: who's busy at the time chosen, and the next times nobody is.
// Pure, so it's unit tested. Times are epoch milliseconds.
import type { CalendarEvent } from "./api";
import { eventTone } from "./eventTone";

export type BusyStatus = "tentative" | "busy" | "oof";
export type Busy = { start: number; end: number; status: BusyStatus };

/** Times are suggested within these hours, Monday to Friday. */
export const WORK_FROM = 9;
export const WORK_TO = 17;
const STEP_MS = 30 * 60_000;

/** What someone has on in `[start, end)`: the worst of it. Null when they're free. */
export function busyAt(busy: Busy[], start: number, end: number): Busy | null {
  const worst = { tentative: 1, busy: 2, oof: 3 };
  let found: Busy | null = null;
  for (const b of busy) if (b.start < end && b.end > start && (!found || worst[b.status] > worst[found.status])) found = b;
  return found;
}

/** What one of your own events takes up. Null when you're free during it. */
export function ownBusy(e: CalendarEvent, times: { start: Date; end: Date }): Busy | null {
  if (e.isCancelled || e.showAs === "free" || e.showAs === "workingElsewhere") return null;
  const tone = eventTone(e);
  if (tone === "declined") return null;
  const status = e.showAs === "oof" ? "oof" : e.showAs === "tentative" || tone !== "confirmed" ? "tentative" : "busy";
  return { start: times.start.getTime(), end: times.end.getTime(), status };
}

/**
 * Someone's busy times without the meeting being edited, which is in their calendar already:
 * moving it by half an hour isn't a clash with itself. Outlook gives each event by itself, so only
 * one with exactly its times goes: whatever else is then is something else. Google joins what
 * touches (`joined`), so its time is cut out of that, but never out of an absence.
 */
export function withoutMeeting(busy: Busy[], start: number, end: number, joined: boolean): Busy[] {
  const exact = busy.filter((b) => b.start === start && b.end === end);
  const it = exact.find((b) => b.status !== "oof") ?? exact[0] ?? (joined ? busy.find((b) => b.status !== "oof" && b.start <= start && b.end >= end) : undefined);
  if (!it) return busy;
  return busy.flatMap((b) => (b === it ? [{ ...b, end: start }, { ...b, start: end }].filter((x) => x.end > x.start) : [b]));
}

/**
 * The next times after `after` when nobody's busy for `length`: on the half hour, in working
 * hours, one after the other rather than overlapping. Looks no further than `until`.
 */
export function nextFree(people: Busy[][], after: number, length: number, until: number, count: number): number[] {
  const all = people.flat().sort((a, b) => a.start - b.start);
  const found: number[] = [];
  const d = new Date(after);
  let day = new Date(d.getFullYear(), d.getMonth(), d.getDate());
  for (; day.getTime() < until && found.length < count; day = new Date(day.getFullYear(), day.getMonth(), day.getDate() + 1)) {
    if (day.getDay() === 0 || day.getDay() === 6) continue;
    // Local hours, also on the day the clocks change.
    const hour = (h: number) => new Date(day.getFullYear(), day.getMonth(), day.getDate(), h).getTime();
    const close = hour(WORK_TO);
    for (let t = hour(WORK_FROM); t + length <= close && t + length <= until && found.length < count; ) {
      const clash = t <= after ? null : all.find((b) => b.start < t + length && b.end > t);
      if (t > after && !clash) {
        found.push(t);
        t += Math.ceil(length / STEP_MS) * STEP_MS;
      } else t += STEP_MS;
    }
  }
  return found;
}

/** The hours of the day to show: a working day, or more when the meeting is outside it. */
export function hoursShown(start: Date, end: Date): { from: number; to: number } {
  const sameDay = start.toDateString() === end.toDateString();
  return { from: Math.min(8, start.getHours()), to: sameDay ? Math.max(18, Math.min(24, end.getHours() + (end.getMinutes() ? 1 : 0))) : 24 };
}

/** "Priya", "Priya and Sam", "Priya, Sam and 2 others". */
export function names(list: string[]): string {
  if (list.length <= 2) return list.join(" and ");
  if (list.length === 3) return `${list[0]}, ${list[1]} and ${list[2]}`;
  return `${list[0]}, ${list[1]} and ${list.length - 2} others`;
}
