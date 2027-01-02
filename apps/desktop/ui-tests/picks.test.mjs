// Tracks picked in the Library or a playlist: into a list, or into a set that is built around them.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';

import { rust } from './page.mjs';

let focused = null;
Node.prototype.focus = function () {
  focused = this;
};
Node.prototype.scrollIntoView ??= () => {};
// The buttons of a row, for where the focus goes.
Node.prototype.querySelectorAll = function (tag) {
  return tag === 'button' ? this.children.flatMap((c) => [...(c.tagName === 'BUTTON' ? [c] : []), ...c.querySelectorAll(tag)]) : [];
};
const calls = [];
const ROWS = [3, 5, 8].map((id) => ({ id, artist: '', title: `T${id}`, file: `${id}.wav`, folder: 'm', review: null, wave: null, bpm: 150, key: '8A', key_source: 'detected', guess: false, energy: 5, seconds: 200, first_beat_ms: 0 }));
const slot = (id) => ({ id, artist: '', title: `T${id}`, file: `${id}.mp3`, seconds: 300, played: 180, bpm: 150, key: '8A', energy: 5, reason: '', problem: '', at: 0 });
const deck = { serial: 0, seconds: 0, heard: 0, tempo: 1, playing: false, gain: 1, eq: [1, 1, 1], level: 0, bpm: null, loop: null, loop_in: null, click: 0, grid_changed: false, grid_saved: true, taps: 0, cues: 0 };
let lists = [{ id: 7, name: 'Friday', tracks: 2 }];
let list = [{ ...ROWS[0] }, { id: 99, gone: true }, { ...ROWS[1] }];
let build = () => ({ slots: [3, 5, 8].map(slot), line: null, left_out: 0, untrusted: 0 });
let refuse = null;
const answers = {
  playlists: () => lists,
  playlist: () => ({ id: 7, name: 'Friday', tracks: list }),
  tags: () => [],
  saved_sets: () => [],
  tracks: () => ({ rows: ROWS, total: 3 }),
  track_ids: () => ROWS.map((r) => r.id),
  add_to_playlist: () => ({ id: 7, name: 'Friday', added: 1, already: 1, warnings: [] }),
  remove_from_playlist: (a) => {
    list = list.toSpliced(a.at, 1);
    return { warnings: [] };
  },
  set_sources: (r) => ({ total: 9, usable: 9, removed: r.removed.length, bpm: [140, 160], mean_seconds: 300, around: r.around.map((id) => ({ id, artist: '', title: `T${id}`, file: `${id}.wav`, usable: id !== 8, why: id === 8 ? 'It has no BPM and key yet. Analyse it in the Library.' : '' })) }),
  build_set: (r) => build(r),
  check_set: (a) => ({ slots: a.ids.map(slot), line: null }),
  set_search: () => ({ rows: [{ ...slot(5), usable: true, fits: true, why: '', next: '' }], total: 1 }),
  player: () => ({ decks: [deck, deck], crossfader: 0.5, master: 0.8, mix: null, problem: null, midi: { ports: [], learning: null, revision: 1, loads: [0, 0] } }),
  mixer_choices: () => ({ beats: 32, seconds: 15, hold: 0.25, bass_swap: true, bands: true, linked: true, moves: 0.375 }),
  midi: () => ({ ports: [], pickup: true, bindings: [], revision: 1 }),
  state: () => app.state,
};
rust((cmd, args) => {
  calls.push([cmd, structuredClone(args)]);
  if (cmd === 'add_to_playlist' && refuse) return Promise.reject(refuse);
  return structuredClone(answers[cmd]?.(args) ?? null);
});
const { app } = await import('../ui/js/app.js');
const { library } = await import('../ui/js/library.js');
const { playlists } = await import('../ui/js/playlists.js');
const { bringSet, keepSet, sets, useInSet, pickedAround } = await import('../ui/js/sets.js');
test.after(() => setImmediate(() => process.exit()));

const went = [];
app.go = (name) => went.push(name);
let homes = 0;
const newHome = () => (app.state = { home: `/m${++homes}`, home_exists: true, tracks: 9, review: 0, notes: [] });

const every = (el) => [el, ...el.children.flatMap(every)];
const tag = (el, name) => every(el).filter((x) => x.tagName === name.toUpperCase());
/** The buttons that say or are called `text`. */
const buttons = (el, text) => tag(el, 'button').filter((b) => b.textContent === text || b.getAttribute('aria-label') === text);
const event = async (el, type, more = {}) => {
  el.dispatchEvent(Object.assign(new Event(type), more));
  await sleep(5);
};
const click = (el, text, i = 0) => {
  const found = buttons(el, text)[i];
  assert.ok(found, `no button ${text}`);
  return event(found, 'click');
};
const dialogs = () => tag(document.body, 'dialog');
const messages = () => document.getElementById('messages').textContent;
async function show(screen) {
  const box = document.createElement('div');
  document.body.append(box);
  await screen(box);
  await sleep(20);
  return box;
}
const last = (cmd) => calls.findLast(([c]) => c === cmd)?.[1];

async function menuOf(box, ...titles) {
  for (const [i, title] of titles.entries()) {
    await event(box.all('tr').find((r) => r.textContent.includes(title)), 'click', { ctrlKey: i > 0 });
  }
  await event(box.all('scroll')[0], 'keydown', { key: 'F10', shiftKey: true });
  return document.body.all('menu').at(-1);
}

test('Library: the menu adds the chosen tracks in the order of the table', async () => {
  newHome();
  const box = await show(library);
  let menu = await menuOf(box, 'T8', 'T3');
  await click(menu, 'Add to playlist... (2 tracks)');
  let [dialog] = dialogs();
  assert.match(dialog.textContent, /Add 2 tracks to a playlist/);
  const [name] = tag(dialog, 'input');
  assert.equal(focused.textContent.startsWith('Friday'), true, 'the first list has the focus');

  refuse = 'A playlist named friday already exists.';
  name.value = 'friday';
  await event(tag(dialog, 'form')[0], 'submit');
  assert.match(dialog.textContent, /already exists/);
  assert.equal(dialogs().length, 1);
  assert.equal(name.value, 'friday');
  assert.deepEqual(last('add_to_playlist'), { name: 'friday', ids: [3, 8] });

  refuse = null;
  await event(buttons(dialog, 'Friday2 tracks')[0], 'click');
  assert.deepEqual(last('add_to_playlist'), { id: 7, ids: [3, 8] });
  assert.equal(dialogs().length, 0);
  assert.match(messages(), /1 added to Friday, 1 was already in it\./);
  box.remove();
});

test('Library: picks are counted, show a button, and are there when the set builder first opens', async () => {
  newHome();
  const box = await show(library);
  const button = () => every(box).find((x) => x.tagName === 'BUTTON' && x.textContent.startsWith('Build a set around'));
  assert.equal(button().hidden, true);
  await click(await menuOf(box, 'T5'), 'Use in set builder');
  await click(await menuOf(box, 'T8', 'T5'), 'Use in set builder (2 tracks)');
  assert.match(messages(), /2 tracks are picked for the set builder\./);
  assert.deepEqual([button().hidden, button().textContent], [false, 'Build a set around 2 tracks']);
  await event(button(), 'click');
  assert.equal(went.at(-1), 'sets');
  box.remove();

  const builder = await show(sets);
  assert.deepEqual(last('set_sources').around, [5, 8]);
  assert.match(builder.textContent, /T5x.*T8 It has no BPM and key yet/);
  await event(builder.all('recipe')[0], 'submit');
  assert.deepEqual(last('build_set').around, [5, 8]);
  assert.equal(builder.all('around').length, 2, 'their rows are marked');

  // Taken out of the set by hand, a track is no longer picked; Undo brings the pick back.
  await click(builder, 'Remove T5 from this set');
  assert.deepEqual([last('check_set').recipe.around, last('set_sources').around], [[8], [8]]);
  await click(builder, 'Undo');
  assert.deepEqual(last('set_sources').around, [5, 8]);
  // A removed track that is picked again is no longer removed.
  await click(builder, 'Remove T3 from this set');
  assert.deepEqual(last('set_sources').removed, [3]);
  useInSet([3]);
  await event(builder.all('recipe')[0], 'submit');
  assert.deepEqual([last('build_set').removed, last('build_set').around], [[], [5, 8, 3]]);

  await click(builder, 'Take off: T5');
  assert.deepEqual(last('set_sources').around, [8, 3]);
  await click(builder, 'Add track...');
  const [dialog] = dialogs();
  await click(dialog, 'Use: T5');
  await event(dialog, 'close');
  assert.deepEqual(last('set_sources').around, [8, 3, 5]);
  await click(builder, 'Clear');
  assert.deepEqual(last('set_sources').around, []);

  useInSet([5]);
  await click(builder, 'New set');
  assert.equal(pickedAround(), 1, 'a pick waits for the next set');
  assert.match(builder.all('queue')[0].textContent, /1 track picked for this set/);
  await click(builder, 'Do not use T5');
  assert.equal(pickedAround(), 0);
  builder.remove();
});

test('a picked track that is swapped for another is not asked for again, one picked since stays', async () => {
  newHome();
  useInSet([5]);
  const builder = await show(sets);
  await event(builder.all('recipe')[0], 'submit');
  useInSet([11]);
  const before = answers.set_search;
  answers.set_search = () => ({ rows: [{ ...slot(9), usable: true, fits: true, why: '', next: '' }], total: 1 });
  await click(builder, 'Swap T5');
  await click(builder, 'Use: T9');
  answers.set_search = before;
  assert.deepEqual(last('check_set').ids, [3, 9, 8]);
  assert.deepEqual(last('check_set').recipe.around, [11]);
  builder.remove();
});

test('picks are kept for a restart, and another master folder has none', () => {
  newHome();
  useInSet([3]);
  const kept = structuredClone(keepSet());
  assert.deepEqual(kept.now.around, [3]);
  delete kept.now.around;
  bringSet(kept);
  assert.equal(pickedAround(), 0, 'an older kept state has none');
  useInSet([3]);
  newHome();
  assert.equal(pickedAround(), 0);
});

test('a blocked answer about picked tracks has fixes that change the recipe', async () => {
  newHome();
  useInSet([3, 5]);
  const builder = await show(sets);
  const start = () => tag(builder, 'input').find((i) => i.getAttribute('placeholder') === 'any');
  start().value = '150';
  await event(start(), 'change');
  build = (r) => (r.around.length > 1
    ? { blocked: { from: null, to: null, around: true, fixes: [{ bpm: true, label: 'Clear start and end BPM' }, { release: [5], label: 'Let go of T5' }] }, why: 'Their tempos are too far apart.' }
    : { slots: [3].map(slot), line: null, left_out: 0, untrusted: 0 });
  await event(builder.all('recipe')[0], 'submit');
  assert.equal(last('build_set').start_bpm, 150);
  assert.match(builder.textContent, /No set can hold all the picked tracks\.Their tempos are too far apart\. The set below/);
  await click(builder, 'Clear start and end BPM');
  assert.equal(last('build_set').start_bpm, null);
  await click(builder, 'Let go of T5');
  assert.deepEqual([last('build_set').around, last('set_sources').around], [[3], [3]]);
  build = () => ({ slots: [3, 5, 8].map(slot), line: null, left_out: 0, untrusted: 0 });
  builder.remove();
});

test('Playlists: Remove takes a row out, also of a file that is gone', async () => {
  newHome();
  const box = await show(playlists);
  await click(box, 'Remove from this playlist: 2');
  assert.deepEqual(last('remove_from_playlist'), { id: 7, at: 1, track: 99 });
  assert.equal(focused.getAttribute('aria-label'), 'Remove from this playlist: T5', 'the next row');
  assert.equal(buttons(box, 'Remove from this playlist: 2').length, 0);
  assert.match(box.textContent, /2 tracks/);
  box.remove();
});

test('Playlists: a set around the list, asked first when it is long', async () => {
  newHome();
  list = [ROWS[1], { id: 99, gone: true }, ROWS[0], ROWS[1]];
  useInSet([8]);
  let box = await show(playlists);
  await click(box, 'Build a set around these');
  assert.deepEqual([dialogs().length, keepSet().now.around, went.at(-1)], [0, [5, 3], 'sets'], 'in place of the pick from before');
  box.remove();

  newHome();
  list = Array.from({ length: 31 }, (_, i) => ({ ...ROWS[0], id: 100 + i }));
  box = await show(playlists);
  await click(box, 'Build a set around these');
  assert.match(dialogs()[0].textContent, /A set must hold them all/);
  await click(dialogs()[0], 'Cancel');
  assert.equal(pickedAround(), 0);
  await click(box, 'Build a set around these');
  await click(dialogs()[0], 'Use them all');
  assert.equal(pickedAround(), 31);
  box.remove();
});
