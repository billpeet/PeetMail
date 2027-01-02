// Positions a day's timed events in columns so overlapping events sit side by side,
// like every calendar app. Pure, so it's unit tested.

export type Timed = { start: Date; end: Date };

export type Placed<T> = {
  item: T;
  /** Minutes from midnight by the clock, clipped to the day. */
  top: number;
  height: number;
  /** Column index within its overlap group, and how many columns that group needs. */
  col: number;
  cols: number;
};

const MIN_HEIGHT = 15;

/** Where a time is in its day, in minutes. By the clock: on the day the clocks change, 9:00 is
 * still at 9:00, though only 8 hours have gone by, or 10. */
export const clockMinutes = (d: Date) => d.getHours() * 60 + d.getMinutes() + d.getSeconds() / 60;

/**
 * Lays out events overlapping the day that starts at `dayStart`. Events spanning midnight are
 * clipped. Each cluster of transitively overlapping events shares a column count, so
 * widths line up within the cluster.
 */
export function layoutDay<T extends Timed>(items: T[], dayStart: Date): Placed<T>[] {
  const next = new Date(dayStart.getFullYear(), dayStart.getMonth(), dayStart.getDate() + 1);
  const sorted = items
    .filter((item) => item.end > dayStart && item.start < next)
    .map((item) => {
      const s = item.start < dayStart ? 0 : clockMinutes(item.start);
      // One over the hour that comes twice can end earlier by the clock than it starts.
      return { item, s, e: item.end >= next ? 24 * 60 : Math.max(s, clockMinutes(item.end)) };
    })
    .sort((a, b) => a.s - b.s || b.e - a.e);

  const out: Placed<T>[] = [];
  let cluster: { x: (typeof sorted)[number]; col: number }[] = [];
  let clusterEnd = -1;
  let colEnds: number[] = [];

  const flush = () => {
    const cols = colEnds.length;
    for (const { x, col } of cluster) {
      out.push({ item: x.item, top: x.s, height: Math.max(MIN_HEIGHT, x.e - x.s), col, cols });
    }
    cluster = [];
    colEnds = [];
  };

  for (const x of sorted) {
    if (x.s >= clusterEnd && cluster.length) flush();
    // First column that's free by the time this event starts.
    let col = colEnds.findIndex((end) => end <= x.s);
    if (col < 0) {
      col = colEnds.length;
      colEnds.push(x.e);
    } else {
      colEnds[col] = x.e;
    }
    cluster.push({ x, col });
    clusterEnd = Math.max(clusterEnd, x.e);
  }
  if (cluster.length) flush();
  return out;
}
