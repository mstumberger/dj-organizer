// Knobs and faders that are used like the ones of our VST: wheel without a click, drag up or right, Shift for
// fine steps, double-click for the default.

import { h, svg } from './dom.js';

/** How far the wheel was turned; 1 is one notch, up is more. */
export function notches(e) {
  // WebKit turns Shift and the wheel into a sideways wheel.
  const old = Math.abs(e.wheelDeltaY ?? 0) >= Math.abs(e.wheelDeltaX ?? 0) ? e.wheelDeltaY : e.wheelDeltaX;
  const plain = Math.abs(e.deltaY) >= Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
  const ticks = old ? old / 120 : -plain / (e.deltaMode === 1 ? 3 : 100);
  return Number.isFinite(ticks) ? ticks : 0;
}

/** Turns wheel events into whole steps. Small movements of a fine wheel add up. */
export function wheelSteps() {
  let sum = 0;
  return (e) => {
    const ticks = notches(e);
    if (!ticks) return 0;
    if (Math.sign(ticks) !== Math.sign(sum)) sum = 0;
    sum += ticks;
    // A thousandth is lost to rounding when, say, 8 parts make one step.
    const whole = Math.trunc(sum + Math.sign(sum) * 0.001);
    sum -= whole;
    return Math.max(-5, Math.min(5, whole));
  };
}

/** Keeps a value in its range and free of the dust that adding small steps leaves. */
export function tidy(value, { min, max }) {
  const dust = (max - min) / 1e6;
  const v = Math.max(min, Math.min(max, Math.round(value / dust) * dust));
  return Math.abs(v) < dust ? 0 : v;
}

/** The value after a move of `dx` and `dy` pixels; the whole range is `travel` pixels. */
export const dragged = (value, dx, dy, fine, { min, max }, travel = 200) =>
  Math.max(min, Math.min(max, value + (dx - dy) / travel * (max - min) * (fine ? 0.1 : 1)));

// The arc of the VST: from 1.25 pi to 2.75 pi, 0 at the top.
const [FROM, TO] = [-0.75 * Math.PI, 0.75 * Math.PI];
const RADIUS = 20;
const at = (part, r) => {
  const a = FROM + part * (TO - FROM);
  return [24 + r * Math.sin(a), 24 - r * Math.cos(a)].map((v) => v.toFixed(2)).join(' ');
};
export function arc(a, b) {
  const [from, to] = a < b ? [a, b] : [b, a];
  if (to - from < 0.002) return '';
  return `M${at(from, RADIUS)}A${RADIUS} ${RADIUS} 0 ${(to - from) * (TO - FROM) > Math.PI ? 1 : 0} 1 ${at(to, RADIUS)}`;
}

function knobFace(origin) {
  const value = svg('path', { class: 'k-value' });
  const hand = svg('path', { class: 'k-hand' });
  const face = svg('svg', { viewBox: '0 0 48 48', 'aria-hidden': 'true' },
    svg('path', { class: 'k-track', d: arc(0, 1) }),
    value,
    svg('circle', { class: 'k-body', cx: 24, cy: 24, r: 14 }),
    origin > 0 && svg('path', { class: 'k-tick', d: `M${at(origin, 21.5)}L${at(origin, 24)}` }),
    hand);
  return {
    face,
    draw(part) {
      value.setAttribute('d', arc(origin, part));
      hand.setAttribute('d', `M${at(part, 4)}L${at(part, 13)}`);
    },
  };
}

function faderFace(origin) {
  const fill = h('i', { class: 'f-value' });
  const hand = h('i', { class: 'f-hand' });
  const tick = h('i', { class: 'f-tick' });
  tick.style.left = `${origin * 100}%`;
  return {
    face: h('span', { class: 'f-line', 'aria-hidden': 'true' }, tick, fill, hand),
    draw(part) {
      fill.style.left = `${Math.min(part, origin) * 100}%`;
      fill.style.width = `${Math.abs(part - origin) * 100}%`;
      hand.style.left = `${part * 100}%`;
    },
  };
}

/**
 * One control of the mixer. It sends its newest value, one call at a time.
 * `rest` is the default; the arc starts there, or at the minimum with `fromMin`.
 * `step`: one notch of the wheel, 1% of the range if not said.
 * `kill`: a click on the label turns the value to 0 and back.
 */
export function control(label, { shape = 'knob', min, max, rest, text, fromMin = false, kill = false, midi, step = (max - min) / 100 }, send) {
  const range = { min, max };
  const part = (v) => (v - min) / (max - min);
  const origin = fromMin ? 0 : part(rest);
  const { face, draw } = shape === 'knob' ? knobFace(origin) : faderFace(origin);
  const short = label.replace(/ of deck .*/, '');
  const output = h('span', { class: 'num c-text', 'aria-hidden': 'true' });
  const turn = h('span', { class: 'c-turn', role: 'slider', tabindex: '0', 'aria-label': label, 'aria-valuemin': min, 'aria-valuemax': max }, face);
  const name = kill
    ? h('button', { type: 'button', class: 'c-name', 'aria-pressed': 'false', 'aria-label': `${label} off`, title: `Switch ${short} off and back` }, short)
    : h('span', { class: 'c-name' }, short);
  const el = h('span', { class: `control ${shape}`, 'data-midi': midi, title: kill ? null : `${label}. Turn the wheel over it or drag it; Shift for fine steps, double-click for the default.` }, name, turn, output);

  let value = rest;
  let shown = null;
  let waiting = null;
  let busy = false;
  let drag = null;
  let before = rest || 1;
  let touched = -1e9;
  const off = () => turn.closest('fieldset')?.disabled;

  function show() {
    if (shown === value) return;
    shown = value;
    draw(part(value));
    output.textContent = text(value);
    turn.setAttribute('aria-valuenow', Number(value.toFixed(3)));
    turn.setAttribute('aria-valuetext', output.textContent);
    if (kill) name.setAttribute('aria-pressed', String(value === 0));
  }
  async function change(v) {
    if (off()) return;
    const next = tidy(v, range);
    touched = performance.now();
    if (next === value) return;
    value = next;
    if (value > 0) before = value;
    waiting = value;
    show();
    if (busy) return;
    busy = true;
    while (waiting !== null) {
      const now = waiting;
      waiting = null;
      await send(now);
    }
    busy = false;
  }

  const steps = wheelSteps();
  el.addEventListener('wheel', (e) => {
    // Never the page behind it, also when this turns nothing.
    e.preventDefault();
    const n = steps(e);
    if (n) change(value + n * step * (e.shiftKey ? 0.1 : 1));
  }, { passive: false });
  turn.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || off()) return;
    turn.setPointerCapture(e.pointerId);
    // The exact value, so that slow fine movements are not rounded away.
    drag = { x: e.clientX, y: e.clientY, value, travel: shape === 'knob' ? 200 : Math.max(100, face.clientWidth) };
  });
  turn.addEventListener('pointermove', (e) => {
    if (!drag) return;
    drag.value = dragged(drag.value, e.clientX - drag.x, e.clientY - drag.y, e.shiftKey, range, drag.travel);
    [drag.x, drag.y] = [e.clientX, e.clientY];
    change(drag.value);
  });
  const release = () => (drag = null);
  turn.addEventListener('pointerup', release);
  turn.addEventListener('pointercancel', release);
  turn.addEventListener('lostpointercapture', release);
  turn.addEventListener('dblclick', () => change(rest));
  turn.addEventListener('keydown', (e) => {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    const one = step * (e.shiftKey ? 0.1 : 1);
    const next = {
      ArrowUp: value + one,
      ArrowRight: value + one,
      ArrowDown: value - one,
      ArrowLeft: value - one,
      PageUp: value + 10 * one,
      PageDown: value - 10 * one,
      Home: min,
      End: max,
    }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    change(next);
  });
  if (kill) name.addEventListener('click', () => change(value === 0 ? before : 0));

  show();
  return {
    el,
    /** What Rust says; not while the user is moving it. */
    set(v) {
      if (busy || drag || performance.now() - touched < 150 || !Number.isFinite(v)) return;
      value = tidy(v, range);
      if (value > 0) before = value;
      show();
    },
  };
}
