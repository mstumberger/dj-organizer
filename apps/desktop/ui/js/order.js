// Changes of the order of a set. Places are gaps between tracks: 0 is before the first, n after the last.

/** The tracks `picked` together at `gap`, in the order they have. */
export function gather(order, picked, gap) {
  const chosen = new Set(picked);
  const others = (part) => part.filter((id) => !chosen.has(id));
  return [...others(order.slice(0, gap)), ...order.filter((id) => chosen.has(id)), ...others(order.slice(gap))];
}

/** One step up (-1) or down (1), for all picked ones together. */
export function step(order, picked, by) {
  const places = picked.map((id) => order.indexOf(id)).filter((i) => i >= 0);
  if (!places.length) return order;
  const gap = by < 0 ? Math.min(...places) - 1 : Math.max(...places) + 2;
  return gather(order, picked, Math.max(0, Math.min(order.length, gap)));
}

/** `id` instead of the track at `i`. One that is in the set changes places with it. */
export function replace(order, id, i) {
  const from = order.indexOf(id);
  return order.map((other, j) => (j === i ? id : j === from ? order[i] : other));
}

/** `id` as a new track at `gap`. One that is in the set moves there. */
export const insert = (order, id, gap) =>
  (order.includes(id) ? gather(order, [id], gap) : [...order.slice(0, gap), id, ...order.slice(gap)]);

/** Without the tracks `gone`, and the track that is then in the place of the first of them. */
export function without(order, gone) {
  const out = new Set(gone);
  const left = order.filter((id) => !out.has(id));
  const at = order.findIndex((id) => out.has(id));
  return { left, next: left[Math.min(at, left.length - 1)] ?? null };
}

/** What is selected after a press on the track at `i`; with `range` all from `last` up to it. */
export function choose(all, picked, i, last, range) {
  const now = new Set(picked);
  const from = range ? all.indexOf(last) : -1;
  if (from >= 0) all.slice(Math.min(from, i), Math.max(from, i) + 1).forEach((id) => now.add(id));
  else if (!now.delete(all[i])) now.add(all[i]);
  return now;
}

export const same = (a, b) => a.length === b.length && a.every((id, i) => id === b[i]);

/**
 * What is under the pointer: `{ gap }` between two rows, or `{ row }` where a row can be replaced
 * (`onto`) and the pointer is on its middle half. `rows` are the edges of the rows from the top down.
 */
export function target(rows, y, onto) {
  if (onto) {
    const row = rows.findIndex((r) => {
      const quarter = (r.bottom - r.top) / 4;
      return y >= r.top + quarter && y <= r.bottom - quarter;
    });
    if (row >= 0) return { row };
  }
  const below = rows.findIndex((r) => y < (r.top + r.bottom) / 2);
  return { gap: below < 0 ? rows.length : below };
}

/** Pixels to scroll at each tick, faster near the edge. */
export function pull(y, top, bottom, edge = 48) {
  if (y < top + edge) return -Math.ceil(Math.min(edge, top + edge - y) / 3);
  if (y > bottom - edge) return Math.ceil(Math.min(edge, y - bottom + edge) / 3);
  return 0;
}
