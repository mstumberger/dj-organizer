// The flow of a set: the curves the user draws for BPM and energy, and the set that was found over them.

import { h, minutes, svg } from './dom.js';

const LEFT = 44;
const RIGHT = 16;
const LANES = {
  bpm: { name: 'BPM', top: 18, height: 112, min: 40, max: 300, key: 0.5, big: 5, digits: 1 },
  energy: { name: 'Energy', top: 158, height: 64, min: 1, max: 10, key: 0.5, big: 2, digits: 1 },
};
const HEIGHT = 244;
/** Two points are never closer than this part of the set. */
const APART = 0.01;
const MOST = 20;

export const PRESETS = [
  ['steady', 'Steady rise'],
  ['warmup', 'Warm-up', [[0, 0], [0.6, 0.25], [1, 0.6]], [[0, 1], [0.5, 3], [1, 6]]],
  ['peak', 'Peak in the middle', [[0, 0.15], [0.5, 1], [1, 0.3]], [[0, 3], [0.5, 10], [1, 4]]],
  ['waves', 'Two waves', [[0, 0.1], [0.3, 0.7], [0.5, 0.35], [0.8, 1], [1, 0.7]], [[0, 2], [0.3, 8], [0.5, 4], [0.8, 10], [1, 6]]],
  ['drop', 'Drop at the end', [[0, 0.1], [0.8, 1], [1, 0.4]], [[0, 3], [0.8, 10], [1, 3]]],
];

/** The curves of a preset between two BPMs. Null for the steady rise: that one is not drawn. */
export function preset(name, low, high) {
  const [, , bpm, energy] = PRESETS.find((p) => p[0] === name) ?? [];
  if (!bpm) return null;
  const round = (v) => Math.round(v * 10) / 10;
  return {
    bpm: bpm.map(([at, part]) => ({ at, value: round(low + (high - low) * part) })),
    energy: energy.map(([at, value]) => ({ at, value })),
  };
}

const clamp = (v, min, max) => Math.min(max, Math.max(min, v));

/** A new curve with one point moved; the ends stay at the ends and no point passes another. */
export function movePoint(curve, i, at, value, lane) {
  const last = curve.length - 1;
  const place = i === 0 ? 0 : i === last ? 1 : clamp(at, curve[i - 1].at + APART, curve[i + 1].at - APART);
  const { min, max } = LANES[lane];
  return curve.map((p, j) => (j === i ? { at: place, value: clamp(Math.round(value * 10) / 10, min, max) } : p));
}

/** Gives the new curve and the index of the point, or null where there is no room. */
export function addPoint(curve, at, value, lane) {
  if (curve.length >= MOST || curve.some((p) => Math.abs(p.at - at) < 2 * APART)) return null;
  const i = curve.findIndex((p) => p.at > at);
  if (i < 1) return null;
  const { min, max } = LANES[lane];
  const point = { at, value: clamp(Math.round(value * 10) / 10, min, max) };
  return { curve: [...curve.slice(0, i), point, ...curve.slice(i)], i };
}

export const removePoint = (curve, i) =>
  (i <= 0 || i >= curve.length - 1 ? curve : curve.filter((_, j) => j !== i));

/** Where each track starts and ends, from the middles of their places. */
export function edges(slots) {
  const out = [0];
  for (const s of slots) out.push(2 * s.at - out.at(-1));
  return out;
}

/**
 * `changed(wish)` is called after each finished change. `show(...)` draws:
 * wish null is the steady rise; `guide` is what the points stand on then.
 */
export function flowEditor(changed) {
  let wish = null;
  let guide = null;
  let slots = [];
  let kept = new Set();
  let total = 3600;
  let selected = null;
  let drag = null;
  let range = [140, 160];
  let width = 900;

  const chart = svg('svg', { class: 'flow', role: 'group', 'aria-label': 'Flow of the set over time: BPM above, energy below' });
  const readout = h('span', { class: 'num dim grow', role: 'status' });
  const remove = h('button', { type: 'button', onclick: () => drop() }, 'Delete point');
  const add = h('button', { type: 'button', onclick: () => insert() }, 'Add point');
  const el = h('figure', { class: 'flowbox' }, chart,
    h('figcaption', {},
      h('span', { class: 'legend wish' }, 'your flow'),
      h('span', { class: 'legend found' }, 'the set'),
      h('span', { class: 'legend kept' }, 'kept'),
      readout, add, remove),
    h('p', { class: 'hint' }, 'Drag a point. Double-click adds one, Delete removes it, arrow keys move it (Shift: further).'));

  const curves = () => wish ?? guide;
  const x = (at) => LEFT + (width - LEFT - RIGHT) * at;
  const span = (lane) => (lane === 'bpm' ? range : [1, 10]);
  const y = (lane, value) => {
    const { top, height } = LANES[lane];
    const [low, high] = span(lane);
    return top + height * (1 - (clamp(value, low, high) - low) / (high - low));
  };
  const spot = (e) => {
    const box = chart.getBoundingClientRect();
    return [((e.clientX - box.left) * width) / box.width, ((e.clientY - box.top) * HEIGHT) / box.height];
  };
  const at = (px) => clamp((px - LEFT) / (width - LEFT - RIGHT), 0, 1);
  const valueOf = (lane, py) => {
    const { top, height } = LANES[lane];
    const [low, high] = span(lane);
    return low + (high - low) * clamp(1 - (py - top) / height, 0, 1);
  };
  const laneOf = (py) => (py < (LANES.bpm.top + LANES.bpm.height + LANES.energy.top) / 2 ? 'bpm' : 'energy');
  const time = (part) => minutes(part * total);
  const unit = (lane, v) => (lane === 'bpm' ? `${v.toFixed(1)} BPM` : `energy ${v.toFixed(1)}`);

  function fit() {
    const all = [...(curves()?.bpm ?? []).map((p) => p.value), ...slots.map((s) => s.bpm)];
    if (!all.length) return;
    let [low, high] = [Math.floor(Math.min(...all) - 4), Math.ceil(Math.max(...all) + 4)];
    if (high - low < 16) [low, high] = [low - (16 - high + low) / 2, high + (16 - high + low) / 2];
    range = [Math.max(LANES.bpm.min, low), Math.min(LANES.bpm.max, high)];
  }

  function put(lane, curve, i, done) {
    const now = curves();
    wish = { bpm: now.bpm, energy: now.energy, [lane]: curve };
    selected = { lane, i };
    if (done) fit();
    draw();
    if (done) changed(wish);
  }
  function drop() {
    if (!selected) return;
    const { lane, i } = selected;
    const curve = curves()[lane];
    const less = removePoint(curve, i);
    if (less !== curve) put(lane, less, i - 1, true);
  }
  function insert() {
    const { lane, i } = selected ?? { lane: 'bpm', i: 0 };
    const curve = curves()[lane];
    const [a, b] = i < curve.length - 1 ? [curve[i], curve[i + 1]] : [curve[i - 1], curve[i]];
    const more = addPoint(curve, (a.at + b.at) / 2, (a.value + b.value) / 2, lane);
    if (more) put(lane, more.curve, more.i, true);
  }
  function key(e, lane, i) {
    const { key: small, big } = LANES[lane];
    const p = curves()[lane][i];
    const moves = {
      ArrowUp: [0, e.shiftKey ? big : small],
      ArrowDown: [0, e.shiftKey ? -big : -small],
      ArrowLeft: [e.shiftKey ? -0.05 : -0.01, 0],
      ArrowRight: [e.shiftKey ? 0.05 : 0.01, 0],
    };
    if (moves[e.key]) {
      const [dx, dy] = moves[e.key];
      put(lane, movePoint(curves()[lane], i, p.at + dx, p.value + dy, lane), i, true);
    } else if (e.key === 'Delete' || e.key === 'Backspace') {
      selected = { lane, i };
      drop();
    } else if (e.key === 'Enter' || e.key === 'Insert') {
      selected = { lane, i };
      insert();
    } else return;
    e.preventDefault();
  }

  chart.addEventListener('pointerdown', (e) => {
    const point = e.target.closest?.('.point');
    if (!point || e.button !== 0) return;
    e.preventDefault();
    selected = { lane: point.dataset.lane, i: Number(point.dataset.i) };
    drag = { moved: false };
    chart.setPointerCapture(e.pointerId);
    draw();
    chart.querySelector('.point.selected')?.focus();
  });
  chart.addEventListener('pointermove', (e) => {
    if (!drag) return;
    const [px, py] = spot(e);
    const { lane, i } = selected;
    drag.moved = true;
    put(lane, movePoint(curves()[lane], i, at(px), valueOf(lane, py), lane), i, false);
  });
  const end = () => {
    const moved = drag?.moved;
    drag = null;
    if (!moved) return;
    fit();
    draw();
    changed(wish);
  };
  chart.addEventListener('pointerup', end);
  chart.addEventListener('pointercancel', end);
  chart.addEventListener('dblclick', (e) => {
    if (!curves() || e.target.closest?.('.point')) return;
    const [px, py] = spot(e);
    const lane = laneOf(py);
    const more = addPoint(curves()[lane], at(px), valueOf(lane, py), lane);
    if (more) put(lane, more.curve, more.i, true);
  });

  function lane(name) {
    const { top, height, name: title } = LANES[name];
    const [low, high] = span(name);
    const every = name === 'energy' ? 3 : high - low > 60 ? 20 : high - low > 30 ? 10 : 5;
    const marks = [];
    for (let v = name === 'energy' ? 1 : Math.ceil(low / every) * every; v <= high; v += every) {
      marks.push(
        svg('line', { class: 'grid', x1: LEFT, x2: width - RIGHT, y1: y(name, v), y2: y(name, v) }),
        svg('text', { x: LEFT - 6, y: y(name, v) + 4, 'text-anchor': 'end' }, String(v)));
    }
    return [
      svg('rect', { class: 'lane', x: LEFT, y: top, width: Math.max(0, width - LEFT - RIGHT), height }),
      marks,
      svg('text', { class: 'title', x: 0, y: top - 9 }, title),
    ];
  }

  function found() {
    const sides = edges(slots);
    const floor = LANES.energy.top + LANES.energy.height;
    return slots.map((s, i) => {
      const [from, to] = [x(sides[i]), x(sides[i + 1])];
      const middle = (from + to) / 2;
      const mark = `${kept.has(s.id) ? ' kept' : ''}${s.problem ? ' bad' : ''}`;
      const off = (name, value, wanted) => (wanted === null || wanted === undefined ? null
        : svg('line', { class: 'off', x1: middle, x2: middle, y1: y(name, value), y2: y(name, wanted) }));
      const top = y('energy', s.energy);
      return svg('g', { class: `slotmark${mark}` },
        svg('title', {}, `${i + 1}. ${s.title || s.file}: ${s.bpm.toFixed(1)} BPM, energy ${s.energy}`),
        svg('rect', { class: 'bar', x: from + 1, width: Math.max(1, to - from - 2), y: top, height: Math.max(2, floor - top) }),
        svg('line', { class: 'step', x1: from + 1, x2: to - 1, y1: y('bpm', s.bpm), y2: y('bpm', s.bpm) }),
        off('bpm', s.bpm, s.wish_bpm),
        off('energy', s.energy, s.wish_energy),
        to - from > 15 || i % 5 === 4
          ? svg('text', { x: middle, y: LANES.energy.top - 8, 'text-anchor': 'middle' }, String(i + 1)) : null);
    });
  }

  function points(name) {
    const curve = curves()[name];
    return [
      svg('polyline', { class: 'wish', points: curve.map((p) => `${x(p.at)},${y(name, p.value)}`).join(' ') }),
      curve.map((p, i) => {
        const on = selected?.lane === name && selected.i === i;
        return svg('g', {
          class: `point${on ? ' selected' : ''}`,
          'data-lane': name,
          'data-i': i,
          tabindex: 0,
          role: 'slider',
          'aria-label': `${LANES[name].name} point ${i + 1} of ${curve.length}`,
          'aria-valuemin': span(name)[0],
          'aria-valuemax': span(name)[1],
          'aria-valuenow': p.value,
          'aria-valuetext': `${unit(name, p.value)} at ${time(p.at)}`,
          onkeydown: (e) => key(e, name, i),
          onfocus: () => {
            if (selected?.lane === name && selected.i === i) return;
            selected = { lane: name, i };
            draw();
          },
        },
        svg('circle', { class: 'hit', cx: x(p.at), cy: y(name, p.value), r: 14 }),
        svg('circle', { class: 'dot', cx: x(p.at), cy: y(name, p.value), r: on ? 7 : 5.5 }));
      }),
    ];
  }

  function draw() {
    const focused = chart.contains(document.activeElement);
    chart.setAttribute('viewBox', `0 0 ${width} ${HEIGHT}`);
    chart.classList.toggle('steady', !wish);
    const ticks = [0, 0.25, 0.5, 0.75, 1].map((part) => svg('text', {
      x: x(part),
      y: HEIGHT - 6,
      'text-anchor': part === 0 ? 'start' : part === 1 ? 'end' : 'middle',
    }, time(part)));
    chart.replaceChildren(...[
      lane('bpm'), lane('energy'), found(), curves() ? [points('bpm'), points('energy')] : [], ticks,
    ].flat(4));
    if (focused) chart.querySelector('.point.selected')?.focus();
    const p = selected && curves()?.[selected.lane][selected.i];
    if (!p) selected = null;
    readout.textContent = p ? `${unit(selected.lane, p.value)} at ${time(p.at)}` : '';
    const ends = !p || selected.i === 0 || selected.i === curves()[selected.lane].length - 1;
    remove.disabled = ends;
    add.disabled = !curves();
  }

  new ResizeObserver(([entry]) => {
    const now = Math.round(entry.contentRect.width);
    if (now < 1 || now === width) return;
    width = now;
    draw();
  }).observe(chart);

  return {
    el,
    show(now) {
      if (drag) return;
      ({ wish, guide, slots, kept, total } = now);
      fit();
      draw();
    },
  };
}
