// MIDI Learn: a right click on a control of the mixer binds it to a knob or button of a controller. What the
// controller moves goes to the player in Rust; this only shows and changes the bindings.

import { ask, confirm } from './app.js';
import { h } from './dom.js';
import { openMenu } from './menu.js';
import { togglePanel } from './panel.js';

const names = new Map();
let bindings = [];
let revision = null;
let learning = null;
let take = () => {};
let redrawPanel = null;

/** Marks an element as something a controller can move. */
export function bindable(el, target, label) {
  el.dataset.midi = target;
  names.set(target, label);
  return el;
}

const HOW = {
  absolute: 'Knob or fader with ends',
  fine: 'Knob or fader with ends, 14 bits',
  twos: 'Endless knob (1 up, 127 down)',
  centred: 'Endless knob (65 up, 63 down)',
  press: 'Button: each press switches',
  hold: 'Button: on while held',
};
const TURNS = ['absolute', 'twos', 'centred'];
const BUTTONS = ['press', 'hold'];

const learn = async (target) => take(await ask('midi_learn', { target }));

function apply(view) {
  if (!view) return;
  bindings = view.bindings;
  revision = view.revision;
  const bound = new Set(bindings.map((b) => b.target));
  for (const el of document.querySelectorAll('[data-midi]')) el.classList.toggle('bound', bound.has(el.dataset.midi));
  redrawPanel?.(view);
}

async function forget(target) {
  apply(await ask('midi_forget', { target }));
}

/** The line that says what the program waits for. */
const text = h('span', {});
const answers = h('span', { class: 'row tight' }, TURNS.map((how) =>
  h('button', { type: 'button', onclick: async () => take(await ask('midi_answer', { how })) }, HOW[how])));
export const learnLine = h('div', { class: 'learn', role: 'status', hidden: true }, text, answers,
  h('button', { type: 'button', onclick: () => learn(null) }, 'Cancel'));

/** Shows what the player says about controllers. */
export function showMidi(midi) {
  const now = midi.learning;
  if (now?.target !== learning) {
    for (const el of document.querySelectorAll('[data-midi].learning')) el.classList.remove('learning');
    learning = now?.target;
    if (learning) document.querySelector(`[data-midi="${CSS.escape(learning)}"]`)?.classList.add('learning');
  }
  learnLine.hidden = !now;
  answers.hidden = !now?.unclear;
  if (now) {
    const name = names.get(now.target) ?? now.target;
    text.textContent = now.unclear
      ? `What is it that you moved for "${name}"?`
      : `Move the knob or press the button of your controller for "${name}".${midi.ports ? '' : ' No controller is connected yet.'} Escape cancels.`;
  }
  if (midi.revision !== revision) {
    revision = midi.revision;
    ask('midi').then(apply);
  }
}

/** The bindable element at a point, also when it is switched off just now. */
function at(e) {
  const direct = e.target.closest?.('[data-midi]');
  if (direct) return direct;
  return [...document.querySelectorAll('#decks [data-midi]')].find((el) => {
    const r = el.getBoundingClientRect();
    return r.width && e.clientX >= r.left && e.clientX < r.right && e.clientY >= r.top && e.clientY < r.bottom;
  });
}

export function startMidi(onview) {
  take = onview;
  document.addEventListener('contextmenu', (e) => {
    const el = at(e);
    if (!el) return;
    e.preventDefault();
    const target = el.dataset.midi;
    const items = [...(el.menuItems?.() ?? []), ['MIDI Learn', () => learn(target)]];
    if (bindings.some((b) => b.target === target)) items.push(['Remove MIDI', () => forget(target)]);
    const box = el.getBoundingClientRect();
    const point = e.clientX || e.clientY ? { x: e.clientX, y: e.clientY, up: true } : { x: box.left, y: box.bottom };
    openMenu(names.get(target) ?? target, items, point, () => (el.matches('button') ? el : el.querySelector('[tabindex], button')));
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && learning && !document.querySelector('dialog')) learn(null);
  });
}

const source = (b) => {
  const what = { note: `Note ${b.number}`, control: `Controller ${b.number}`, bend: 'Pitch wheel' }[b.kind];
  return `${b.port}: ${what}, channel ${b.channel + 1}`;
};

function row(b) {
  const same = b.how === 'fine' ? ['fine'] : BUTTONS.includes(b.how) ? BUTTONS : TURNS;
  const how = h('select', {
    'aria-label': `Kind of control for ${names.get(b.target) ?? b.target}`,
    onchange: async () => apply(await ask('midi_change', { target: b.target, how: how.value })),
  }, same.map((v) => h('option', { value: v }, HOW[v])));
  how.value = b.how;
  return h('li', {}, h('b', {}, names.get(b.target) ?? b.target), h('span', { class: 'dim' }, source(b)), how,
    h('button', { type: 'button', class: 'plain', onclick: () => forget(b.target) }, 'Remove'));
}

export function midiPanel(button) {
  const ports = h('ul', { class: 'ports' });
  const list = h('ul', { class: 'bindings' });
  const pickup = h('input', { type: 'checkbox', onchange: async () => apply(await ask('midi_change', { pickup: pickup.checked })) });
  const all = h('button', {
    type: 'button',
    onclick: async () => {
      if (await confirm('Forget all MIDI bindings?', ['Every knob and button of your controllers has to be learned again.'], 'Forget all', { danger: true })) await forget(null);
    },
  }, 'Forget all');
  let known = null;
  const showPorts = (view) => ports.replaceChildren(...(view.ports.length
    ? view.ports.map((p) => h('li', {}, h('i', { class: p.active ? 'on' : null, title: p.active ? 'It is sending' : 'Quiet' }), p.name, p.problem && h('span', { class: 'warn' }, p.problem)))
    : [h('li', { class: 'dim' }, 'No MIDI controller is connected. It appears here as soon as you plug it in.')]));
  const show = (view) => {
    showPorts(view);
    pickup.checked = view.pickup;
    all.disabled = !view.bindings.length;
    // Only when they changed, so that an open list is not taken away.
    const text = JSON.stringify(view.bindings);
    if (text === known) return;
    known = text;
    list.replaceChildren(...(view.bindings.length ? view.bindings.map(row) : [h('li', { class: 'dim' }, 'Nothing is bound yet.')]));
  };
  const body = h('div', { class: 'midi' }, ports,
    h('p', { class: 'hint' }, 'Right-click a knob, fader or button of the mixer and choose MIDI Learn, then move it on the controller.'),
    h('div', { class: 'row' }, ['a', 'b'].map((d) =>
      h('button', { type: 'button', onclick: () => learn(`${d}.load`) }, `Learn: load on deck ${d.toUpperCase()}`))),
    h('label', { class: 'check' }, pickup, 'Pick up: a knob takes hold when it passes the value in the mixer, so nothing jumps'),
    h('h3', {}, 'Bindings'), list, all);
  let timer = null;
  const opened = togglePanel(button, 'MIDI', body, () => {
    clearTimeout(timer);
    redrawPanel = null;
  });
  if (!opened) return;
  redrawPanel = show;
  const poll = async () => {
    const view = await ask('midi');
    if (!redrawPanel || !view) return;
    apply(view);
    timer = setTimeout(poll, 400);
  };
  poll();
}
