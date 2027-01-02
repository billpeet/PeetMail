// Where events go in the month view: for each week, which row of its days each one is in. One
// over several days is a bar across them, cut where the week ends. Pure, so it's unit tested.

export type Placed<T> = {
  event: T;
  /** Day of the week (0-6) it starts on, and how many it covers. */
  col: number;
  span: number;
  /** Row, from the top. */
  lane: number;
  /** It began before this week, or goes on after it. */
  before: boolean;
  after: boolean;
  /** A bar: all day, or over more than one. */
  bar: boolean;
};

export type Item<T> = { start: Date; end: Date; allDay: boolean; event: T };

/** Days from `from` to the day `d` is on. Rounded: the clocks may change in between. */
const daysFrom = (from: Date, d: Date) => Math.round((new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime() - from.getTime()) / 86_400_000);

/** The days (counted from `from`) an event is on, the last one not included. */
function days<T>(from: Date, e: Item<T>): [number, number] {
  const first = daysFrom(from, e.start);
  if (e.allDay) return [first, Math.max(first + 1, daysFrom(from, e.end))];
  // One that ends at midnight isn't on the next day; one late at night is on the day it starts.
  const { start: s } = e;
  const sameTimeNextDay = new Date(s.getFullYear(), s.getMonth(), s.getDate() + 1, s.getHours(), s.getMinutes());
  if (e.end < sameTimeNextDay) return [first, first + 1];
  return [first, Math.max(first + 1, daysFrom(from, new Date(e.end.getTime() - 1)) + 1)];
}

/** Each of the `weeks` from `from` (a local midnight), with what's in it. */
export function layoutMonth<T>(items: Item<T>[], from: Date, weeks: number): Placed<T>[][] {
  const all = items.map((e) => {
    const [first, end] = days(from, e);
    return { ...e, first, end, bar: e.allDay || end - first > 1 };
  });
  // Bars on top, longest first, so they lie together; then by time.
  all.sort((a, b) => Number(b.bar) - Number(a.bar) || (a.bar ? a.first - b.first || b.end - a.end : 0) || a.start.getTime() - b.start.getTime());
  return Array.from({ length: weeks }, (_, w) => {
    const [start, stop] = [w * 7, w * 7 + 7];
    const taken: boolean[][] = [];
    return all
      .filter((e) => e.first < stop && e.end > start)
      .map((e) => {
        const [col, to] = [Math.max(e.first, start) - start, Math.min(e.end, stop) - start];
        let lane = 0;
        const free = (l: number) => Array.from({ length: to - col }, (_, i) => col + i).every((d) => !taken[l]?.[d]);
        while (!free(lane)) lane++;
        taken[lane] ??= [];
        for (let d = col; d < to; d++) taken[lane][d] = true;
        return { event: e.event, col, span: to - col, lane, before: e.first < start, after: e.end > stop, bar: e.bar };
      });
  });
}

/** What of a week fits in `rows` rows, and how many more each day has. Those get the last row. */
export function fitWeek<T>(week: Placed<T>[], rows: number): { shown: Placed<T>[]; more: number[] } {
  const more = [0, 0, 0, 0, 0, 0, 0];
  if (week.every((p) => p.lane < rows)) return { shown: week, more };
  const shown = week.filter((p) => p.lane < rows - 1);
  for (const p of week) if (p.lane >= rows - 1) for (let d = p.col; d < p.col + p.span; d++) more[d]++;
  return { shown, more };
}
