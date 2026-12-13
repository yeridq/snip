/* Justified rows: every capture keeps its shape, each row is scaled so its tiles meet the gallery's edges exactly,
 * and the last row of a day keeps the target height rather than stretching. Extreme shapes (a long scrolling
 * capture, a strip of toolbar) are clamped to a sane tile and shown whole inside it, on the dark well. */

export type Cell = { i: number; w: number };
/** full: scaled to meet both edges; otherwise the last, unstretched row */
export type Row = { h: number; cells: Cell[]; full: boolean };

/** The shapes a tile may take; anything beyond is letterboxed inside it. */
export const MIN_ASPECT = 0.56;
export const MAX_ASPECT = 2.8;

export const tileAspect = (w: number, h: number) =>
  Math.min(MAX_ASPECT, Math.max(MIN_ASPECT, h > 0 ? w / h : 16 / 9));

/** The row height to aim for at this gallery width. */
export const targetHeight = (width: number) => Math.max(150, Math.min(224, Math.round(width / 5.2)));

export function justify(aspects: number[], width: number, target: number, gap: number): Row[] {
  if (width <= 0) return [];
  const rows: Row[] = [];
  const maxH = target * 1.3;
  const room = (n: number) => width - gap * (n - 1);

  const flush = (idx: number[], sum: number, full: boolean) => {
    const h = full ? room(idx.length) / sum : target;
    const widths = idx.map((i) => Math.floor(aspects[i] * h));
    if (full) widths[widths.length - 1] += room(idx.length) - widths.reduce((a, b) => a + b, 0);
    rows.push({ h: Math.round(h), cells: idx.map((i, k) => ({ i, w: Math.max(1, widths[k]) })), full });
  };

  let cur: number[] = [];
  let sum = 0;
  for (let i = 0; i < aspects.length; i++) {
    const a = aspects[i];
    cur.push(i);
    sum += a;
    const h = room(cur.length) / sum;
    if (h > target) continue;
    // Full with this one. Would the row sit nearer the target without it?
    if (cur.length > 1) {
      const without = sum - a;
      const hWithout = room(cur.length - 1) / without;
      if (hWithout <= maxH && hWithout - target < target - h) {
        flush(cur.slice(0, -1), without, true);
        cur = [i];
        sum = a;
        if (room(1) / a <= target) {
          flush(cur, sum, true);
          cur = [];
          sum = 0;
        }
        continue;
      }
    }
    flush(cur, sum, true);
    cur = [];
    sum = 0;
  }
  if (cur.length) flush(cur, sum, false);
  return rows;
}

/** A day's height: its header and its rows. */
export const HEADER_H = 44;
export const ROW_GAP = 8;
export const groupHeight = (rows: Row[]) =>
  HEADER_H + rows.reduce((t, r) => t + r.h, 0) + Math.max(0, rows.length - 1) * ROW_GAP;

/** Days that fill less than one row share a line, each under its own heading (a week with a recording a day would
 * otherwise be a column of lone tiles). */
export const SHELF_GAP = 28;
/** a small day is never narrower than its heading needs */
const MIN_DAY_W = 185;

export type Laid<G> = G & { rows: Row[]; width: number; height: number };
export type Block<G> = { kind: "day"; day: Laid<G> } | { kind: "shelf"; days: Laid<G>[]; height: number };

export function pack<G>(days: Laid<G>[], width: number): Block<G>[] {
  const out: Block<G>[] = [];
  let shelf: Laid<G>[] = [];
  let used = 0;
  const flush = () => {
    if (shelf.length === 1) out.push({ kind: "day", day: shelf[0] });
    else if (shelf.length) out.push({ kind: "shelf", days: shelf, height: Math.max(...shelf.map((d) => d.height)) });
    shelf = [];
    used = 0;
  };
  for (const d of days) {
    const small = d.rows.length === 1 && !d.rows[0].full;
    if (!small) {
      flush();
      out.push({ kind: "day", day: d });
      continue;
    }
    const w = Math.max(MIN_DAY_W, d.width);
    if (shelf.length && used + SHELF_GAP + w > width) flush();
    shelf.push({ ...d, width: w });
    used += (shelf.length > 1 ? SHELF_GAP : 0) + w;
  }
  flush();
  return out;
}

/** how wide a single row is: its tiles and the gaps between them */
export const rowWidth = (r: Row, gap: number) => r.cells.reduce((t, c) => t + c.w, 0) + gap * (r.cells.length - 1);
