/**
 * Subsequence match, as the command palette and the folder picker use it: 0 when `q`'s
 * letters aren't all in `label` in order; tighter and earlier matches score higher.
 */
export function fuzzyScore(label: string, q: string): number {
  if (!q) return 1;
  const l = label.toLowerCase();
  let pos = -1;
  let gaps = 0;
  for (const ch of q.toLowerCase()) {
    const next = l.indexOf(ch, pos + 1);
    if (next < 0) return 0;
    gaps += next - pos - 1;
    pos = next;
  }
  return Math.max(1, 100 - gaps - (l.startsWith(q.toLowerCase()) ? 0 : 10));
}
