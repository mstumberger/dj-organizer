// How the tracks of a preview go into each other: one setting for the whole program.

import { ask } from './app.js';
import { h, svg } from './dom.js';
import { control } from './knob.js';
import { togglePanel } from './panel.js';

const LENGTHS = [8, 16, 32, 64, 128];
let choices = null;
let bpm = null;
const listeners = new Set();
const buttons = new Set();

/** Calls back with the choices now and after every change, until the function it gives is called. */
export function onChoices(f) {
  listeners.add(f);
  if (choices) f(choices);
  return () => listeners.delete(f);
}

export async function choose(change) {
  const next = await ask('mixer_choices', change);
  if (!next) return;
  choices = next;
  for (const b of [...buttons]) {
    if (b.isConnected) b.textContent = label();
    else buttons.delete(b);
  }
  listeners.forEach((f) => f(choices));
}

const long = (beats) => (bpm ? `${beats} beats (${(beats * 60 / bpm).toFixed(1)} s)` : `${beats} beats`);
const label = () => `Transition: ${choices ? long(choices.beats) : '...'}`;

/** The tempo that beats are shown as seconds at; null when nothing plays. */
export function setBpm(next) {
  const rounded = next && Math.round(next * 10) / 10;
  if (rounded === bpm) return;
  bpm = rounded;
  for (const b of buttons) b.textContent = label();
  listeners.forEach((f) => choices && f(choices));
}

/** Both tracks over the length of the transition, as the crossfader makes them. */
export function curve({ moves, bass_swap: swap, curve: full = 0 }) {
  const place = (x) => (x < moves ? 0.5 * x / moves : x > 1 - moves ? 1 - 0.5 * (1 - x) / moves : 0.5);
  const level = (away) => Math.cos(Math.max(0, (away - full) / (1 - full)) * Math.PI / 2);
  const line = (side) => `M${Array.from({ length: 101 }, (_, i) => `${3 * i} ${(76 - 66 * level(side(place(i / 100)))).toFixed(1)}`).join('L')}`;
  const text = (x, y, anchor, words, name) => svg('text', { x, y, 'text-anchor': anchor, class: name }, words);
  return svg('svg', { class: 'curve', viewBox: '0 0 300 96', role: 'img', 'aria-label': 'How loud both tracks are during the transition' },
    svg('rect', { class: 'rest', x: 300 * moves, y: 0, width: 300 * Math.max(0, 1 - 2 * moves), height: 80 }),
    swap && svg('path', { class: 'swap', d: 'M150 0V80' }),
    svg('path', { class: 'out', d: line((x) => x) }),
    svg('path', { class: 'in', d: line((x) => 1 - x) }),
    text(4, 22, 'start', 'this track', 'out'), text(296, 22, 'end', 'next track', 'in'),
    text(150, 92, 'middle', swap ? 'bass changes over' : 'both basses play'));
}

function open(button) {
  const length = h('select', { onchange: () => choose({ beats: Number(length.value) }) });
  const swap = h('input', { type: 'checkbox', onchange: () => choose({ bass_swap: swap.checked }) });
  const share = { shape: 'fader', min: 0, max: 75, step: 1, text: (v) => `${Math.round(v)}%` };
  const hold = control('Rest in the middle', { ...share, rest: 50, fromMin: true }, (v) => choose({ hold: Math.round(v) / 100 }));
  const seconds = control('Plain crossfade', { ...share, min: 2, max: 30, step: 1, rest: 8, fromMin: true, text: (v) => `${v.toFixed(1)} s` }, (v) => choose({ seconds: Math.round(v * 10) / 10 }));
  const picture = h('div', {});
  const show = (c) => {
    length.replaceChildren(...LENGTHS.map((n) => h('option', { value: n }, long(n))));
    length.value = c.beats;
    hold.set(c.hold * 100);
    seconds.set(c.seconds);
    swap.checked = c.bass_swap;
    picture.replaceChildren(curve(c));
  };
  const body = h('div', { class: 'transition' }, picture,
    h('label', { class: 'field' }, 'Length', length),
    hold.el,
    h('label', { class: 'check' }, swap, 'Swap the bass in the middle'),
    seconds.el,
    h('p', { class: 'hint' }, 'The plain crossfade is for tracks without a beat grid or with tempos too far apart. A change counts from the next transition; "Again" plays this one with it.'));
  let off = () => {};
  if (togglePanel(button, 'Transition', body, () => off())) off = onChoices(show);
}

export function transitionButton() {
  const b = h('button', { type: 'button', 'aria-expanded': 'false', title: 'Length and shape of the transitions of a preview', onclick: () => open(b) }, label());
  buttons.add(b);
  return b;
}
