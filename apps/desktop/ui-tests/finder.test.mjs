import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';

import { rust } from './page.mjs';

const deck = (serial, playing) => ({ serial, playing, seconds: 0, heard: 0, tempo: 1, gain: 1, eq: [1, 1, 1], level: 0, bpm: null, loop: null, loop_in: null, click: 0, grid_changed: false, grid_saved: true, taps: 0 });
const player = { decks: [deck(1, true), deck(2, false)], crossfader: 0.5, master: 0.8, mix: null, problem: null, midi: { ports: 0, learning: null, revision: 1, loads: [0, 0] } };
const calls = [];
const track = (id, title, more = {}) => ({ id, artist: '', title, file: `${title}.mp3`, bpm: 150, key: '8A', energy: 5, reason: '', next: '', why: '', at: null, fits: true, usable: true, ...more });
/** Answers to searches, one by one, when the test wants them. */
const waiting = [];
rust((cmd, args) => {
  calls.push([cmd, args]);
  if (cmd === 'set_search') return new Promise((resolve) => waiting.push({ search: args.search, fresh: args.fresh, resolve: (rows) => resolve({ rows, total: rows.length }) }));
  if (cmd === 'deck_load') player.decks[args.deck] = deck(10 + calls.length, false);
  if (cmd === 'deck') player.decks[args.deck].playing = true;
  if (cmd === 'deck_info') return null;
  if (cmd === 'mixer_choices') return { beats: 32, seconds: 15, hold: 0.25, bass_swap: true, bands: true, linked: true, moves: 0.375 };
  if (cmd === 'midi') return { ports: [], pickup: true, bindings: [], revision: 1 };
  return structuredClone(player);
});
const { finder, freeDeck } = await import('../ui/js/finder.js');
test.after(() => setImmediate(() => process.exit()));

const tags = (el, name) => (el.getAttribute('role') === name ? [el] : []).concat(el.children.flatMap((c) => tags(c, name)));
function open() {
  const taken = [];
  let closed = 0;
  const box = finder({
    label: 'x',
    find: (search, fresh) => ({ search, fresh }),
    word: (row) => (row.usable ? 'Use' : null),
    take: (row) => taken.push(row.id),
    close: () => closed++,
  });
  const [input] = tags(box.el, 'combobox');
  const type = (text) => {
    input.value = text;
    input.dispatchEvent(new Event('input'));
  };
  const key = (name, more = {}) => input.dispatchEvent(Object.assign(new Event('keydown'), { key: name, ...more }));
  input.value = '';
  return { box, type, key, taken, closed: () => closed, shown: () => tags(box.el, 'option').map((o) => o.all('title')[0].textContent) };
}
const answer = async (search, ...rows) => {
  waiting.splice(waiting.findIndex((w) => w.search === search), 1)[0].resolve(rows);
  await sleep(0);
};

test('an older answer never replaces a newer one', async () => {
  const f = open();
  assert.equal(waiting[0].fresh, true);
  f.type('a');
  f.type('ab');
  await answer('ab', track(2, 'ab'));
  assert.deepEqual(f.shown(), ['ab']);
  await answer('a', track(1, 'a'));
  await answer(waiting[0].search, track(3, 'best'));
  assert.deepEqual(f.shown(), ['ab']);
});

test('enter takes what was typed, not what is still shown', async () => {
  const f = open();
  await answer(waiting[0].search, track(1, 'best'), track(2, 'second'));
  f.key('ArrowDown');
  f.key('Enter');
  await sleep(0);
  assert.deepEqual(f.taken, [2]);
  f.type('new');
  f.key('Enter');
  await sleep(0);
  assert.deepEqual(f.taken, [2]);
  await answer('new', track(9, 'new'));
  assert.deepEqual(f.taken, [2, 9]);
  // One that cannot be used is not taken.
  f.type('dumb');
  await answer('dumb', track(5, 'dumb', { usable: false, fits: false }));
  f.key('Enter');
  await sleep(0);
  assert.deepEqual(f.taken, [2, 9]);
  f.key('Escape');
  assert.equal(f.closed(), 1);
});

test('shift and enter plays on the deck that rests, and there again', async () => {
  const f = open();
  await answer(waiting[0].search, track(1, 'best'), track(2, 'second'));
  const done = () => calls.filter(([cmd]) => cmd === 'deck_load' || cmd === 'deck').map(([cmd, a]) => [cmd, a.deck, a.id ?? a.action]);
  f.key('Enter', { shiftKey: true });
  await sleep(5);
  assert.deepEqual(done(), [['deck_load', 1, 1], ['deck', 1, 'play']]);
  f.key('ArrowDown');
  f.key('Enter', { shiftKey: true });
  await sleep(5);
  assert.deepEqual(done().slice(2), [['deck_load', 1, 2], ['deck', 1, 'play']]);
  assert.deepEqual(f.taken, []);
});

test('a deck that plays is not free, and an empty one is taken first', () => {
  const view = (...decks) => ({ decks, mix: null });
  assert.equal(freeDeck(view(deck(1, false), deck(0, false))), 1);
  assert.equal(freeDeck(view(deck(1, false), deck(2, true))), 0);
  assert.equal(freeDeck(view(deck(1, true), deck(2, true))), null);
  assert.equal(freeDeck(view(deck(1, true), deck(2, true)), { deck: 0, serial: 1 }), 0);
  assert.equal(freeDeck(view(deck(1, true), deck(2, true)), { deck: 0, serial: 7 }), null);
  assert.equal(freeDeck({ ...view(deck(0, false), deck(0, false)), mix: { running: true } }), null);
});
