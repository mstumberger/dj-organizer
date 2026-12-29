// The eight cue pads of a deck, and how cues and the parts of a track look.

import { h, minutes } from './dom.js';
import { bindable } from './midi.js';
import { togglePanel } from './panel.js';

const SLOTS = [...'ABCDEFGH'];
const KINDS = { mix_in: ['Mix in', 0x6fce8a, 'In'], drop: ['Drop', 0xffb020], break: ['Break', 0xc78bea], mix_out: ['Mix out', 0xff7aa8, 'Out'] };
const PLAIN = 0x6fc3ff;
const COLORS = [0x6fce8a, 0xffb020, 0xc78bea, 0xff7aa8, 0x6fc3ff, 0xff5a4d, 0xf5e663, 0xffffff];
const PARTS = { intro: '#5b6476', main: '#4f9d69', break: '#8f62ad', outro: '#5b6476' };
const LOOPS = [4, 8, 16, 32];

const hex = (color) => `#${color.toString(16).padStart(6, '0')}`;
export const colorOf = (cue) => hex(cue.color ?? KINDS[cue.kind]?.[1] ?? PLAIN);
export const nameOf = (cue) => cue.name || KINDS[cue.kind]?.[0] || '';
/** On a narrow pad "Mix in" and "Mix out" would be cut to the same letters. */
const shortOf = (cue) => {
  const [long, , short] = KINDS[cue.kind] ?? [];
  return (nameOf(cue) === long && short) || nameOf(cue) || minutes(Math.floor(cue.at));
};
/** What stands at a cue in the zoomed waveform. */
export const flagOf = (cue) => `${SLOTS[cue.slot]} ${nameOf(cue)}`.trim();

/** One line for the tooltip of a pad. */
export function sayCue(cue) {
  const from = cue.manual ? '' : `, found by the analysis${cue.sure === null ? '' : ` (${Math.round(cue.sure * 100)}% sure)`}`;
  return `${nameOf(cue) || 'Cue'} at ${minutes(Math.floor(cue.at))}${from}`;
}

/** The parts of the track as a thin line, as wide as the waveform below it. */
export function drawParts(canvas, sections, seconds) {
  const c = canvas.getContext('2d');
  c.clearRect(0, 0, canvas.width, canvas.height);
  for (const s of sections) {
    const [from, to] = [s.start, s.end].map((t) => Math.round(t / seconds * canvas.width));
    c.fillStyle = PARTS[s.part] ?? PARTS.intro;
    c.fillRect(from, 0, Math.max(1, to - from - 1), canvas.height);
  }
}

/** Where the cues are in the picture of the whole track. */
export function drawCues(c, cues, seconds, width, height, unit) {
  c.font = `bold ${9 * unit}px sans-serif`;
  for (const cue of cues) {
    const x = Math.min(width - 2 * unit, Math.round(cue.at / seconds * width));
    // At the end of the track the flag points back.
    const flag = Math.min(x, width - 9 * unit);
    c.fillStyle = colorOf(cue);
    c.fillRect(x, 0, 2 * unit, height);
    c.fillRect(flag, height - 10 * unit, 9 * unit, 10 * unit);
    c.fillStyle = '#0f1115';
    c.fillText(SLOTS[cue.slot], flag + 1.5 * unit, height - 1.5 * unit);
  }
}

/** `send(action, value)` tells Rust; `usable()` is false while a preview has the deck. */
export function cuePads(deck, { send, usable }) {
  let cues = [];
  const at = (slot) => cues.find((c) => c.slot === slot);

  function edit(slot) {
    const cue = at(slot);
    const name = h('input', { type: 'text', maxlength: '40', value: nameOf(cue), 'aria-label': 'Name' });
    const save = () => name.value.trim() !== nameOf(cue) && send('pad_name', { slot, name: name.value });
    name.addEventListener('change', save);
    const color = (value, label) => {
      const button = h('button', { type: 'button', class: 'color', title: label, 'aria-label': label, onclick: () => send('pad_color', { slot, color: value }) });
      button.style.background = hex(value);
      return button;
    };
    const named = ['Green', 'Amber', 'Violet', 'Pink', 'Blue', 'Red', 'Yellow', 'White'];
    togglePanel(pads[slot], `Cue ${SLOTS[slot]}`, h('div', { class: 'looks' },
      h('label', { class: 'field' }, 'Name', name),
      h('div', { class: 'row tight', role: 'group', 'aria-label': 'Colour' }, COLORS.map((v, i) => color(v, named[i]))),
      h('p', { class: 'hint' }, 'The mix preview takes a cue named "Mix in" or "Mix out", or made one in its menu, exactly where it is.')));
    name.select();
  }

  /** What a right click offers, above MIDI Learn. */
  function menu(slot) {
    if (!usable()) return [];
    const cue = at(slot);
    const back = ['Bring back the automatic cues', () => send('pad_restore')];
    if (!cue) return [['Set a cue here', () => send('pad_set', slot)], back];
    const use = (kind) => [`Use as ${KINDS[kind][0]}`, () => send('pad_kind', { slot, kind })];
    return [
      ['Name and colour...', () => edit(slot)],
      ['Move to the play position', () => send('pad_set', slot)],
      ...LOOPS.map((beats) => [`Loop ${beats} beats from here`, () => send('pad_loop', { slot, beats })]),
      ...['mix_in', 'mix_out'].filter((kind) => cue.kind !== kind).map(use),
      ['Delete', () => send('pad_delete', slot)],
      back,
    ];
  }

  const pads = SLOTS.map((letter, slot) => {
    const pad = h('button', { type: 'button', class: 'pad', onclick: () => send('pad', slot) }, h('b', {}, letter), h('span', {}));
    pad.menuItems = () => menu(slot);
    return bindable(pad, `${deck.toLowerCase()}.cue:${slot + 1}`, `Cue ${letter}, deck ${deck}`);
  });

  function show(next) {
    cues = next;
    pads.forEach((pad, slot) => {
      const cue = at(slot);
      pad.classList.toggle('filled', Boolean(cue));
      pad.classList.toggle('auto', Boolean(cue && !cue.manual));
      pad.style.setProperty('--cue', cue ? colorOf(cue) : 'transparent');
      pad.lastChild.textContent = cue ? shortOf(cue) : '';
      const text = cue ? `${sayCue(cue)}. Press to go there, right-click for more` : 'Empty: press to set a cue here';
      pad.title = text;
      pad.setAttribute('aria-label', `Cue ${SLOTS[slot]} of deck ${deck}. ${text}`);
    });
  }
  show([]);
  return { el: h('div', { class: 'pads', role: 'group', 'aria-label': `Cues of deck ${deck}` }, pads), show };
}
