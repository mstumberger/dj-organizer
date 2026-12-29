// Removing tracks on the set builder screen, with a stand-in for Rust that keeps the order it is given.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';

import { rust } from './page.mjs';

globalThis.localStorage = { getItem: () => null, setItem() {}, removeItem() {} };
const calls = [];
const slot = (id) => ({ id, artist: '', title: `T${id}`, file: `${id}.mp3`, seconds: 300, played: 180, bpm: 150, key: '8A', energy: 5, reason: '', problem: '', at: 0 });
const answers = {
  playlists: () => [], tags: () => [], saved_sets: () => [],
  set_sources: (r) => ({ total: 9, usable: 9 - r.removed.length, removed: r.removed.length, bpm: [140, 160], mean_seconds: 300 }),
  build_set: () => ({ slots: [1, 2, 3, 4, 5].map(slot), line: null, left_out: 0, untrusted: 0 }),
  check_set: (a) => ({ slots: a.ids.map(slot), line: null }),
};
rust((cmd, args) => {
  calls.push([cmd, structuredClone(args)]);
  return structuredClone(answers[cmd]?.(args) ?? null);
});
const { app } = await import('../ui/js/app.js');
const { sets } = await import('../ui/js/sets.js');
test.after(() => setImmediate(() => process.exit()));

const last = (cmd) => calls.findLast(([c]) => c === cmd)?.[1];
const every = (el) => [el, ...el.children.flatMap(every)];
async function screen() {
  app.state = { home: `/m${calls.length}`, home_exists: true, tracks: 9 };
  const box = new Node();
  document.body.append(box);
  await sets(box);
  const buttons = (text) => every(box).filter((el) => el.textContent === text && el.children.length === 1 && !el.children[0].children.length);
  const click = async (text, i = 0) => {
    buttons(text)[i].dispatchEvent(new Event('click'));
    await sleep(0);
  };
  const press = async (i, more = {}) => {
    box.all('grip')[i - 1].dispatchEvent(Object.assign(new Event('click'), more));
    await sleep(0);
  };
  box.all('recipe')[0].dispatchEvent(new Event('submit'));
  await sleep(0);
  return {
    box, click, press,
    shown: () => box.all('name').map((el) => Number(el.textContent.slice(1))),
    key: async (key, more = {}) => {
      document.dispatchEvent(Object.assign(new Event('keydown'), { key, ...more }));
      await sleep(0);
    },
  };
}

test('Remove makes the set shorter, and Change the others is told what stays out', async () => {
  const s = await screen();
  await s.click('Keep all');
  await s.click('Remove', 1);
  assert.deepEqual(s.shown(), [1, 3, 4, 5]);
  const sent = last('check_set');
  assert.deepEqual([sent.recipe.removed, sent.recipe.tracks], [[2], 4]);
  assert.deepEqual(sent.recipe.locks.map((k) => [k.position, k.id]), [[1, 1], [2, 3], [3, 4], [4, 5]]);
  await s.click('Keep none');
  await s.click('Change all');
  assert.deepEqual([last('build_set').removed, last('build_set').tracks], [[2], 4]);
  s.box.remove();
});

test('several at once are one step for Undo', async () => {
  const s = await screen();
  await s.press(2);
  await s.press(4, { shiftKey: true });
  await s.key('Delete');
  assert.deepEqual(s.shown(), [1, 5]);
  assert.equal(last('set_sources').removed.length, 3);
  await s.click('Undo');
  assert.deepEqual(s.shown(), [1, 2, 3, 4, 5]);
  assert.deepEqual(last('set_sources').removed, []);
  await s.click('Redo');
  assert.deepEqual(s.shown(), [1, 5]);
  s.box.remove();
});

test('Escape ends the selection, and Delete then removes nothing', async () => {
  const s = await screen();
  await s.press(2);
  await s.key('Escape');
  await s.key('Delete');
  assert.deepEqual(s.shown(), [1, 2, 3, 4, 5]);
  // All of them cannot go.
  await s.press(1);
  await s.press(5, { shiftKey: true });
  await s.key('Delete');
  assert.equal(s.shown().length, 5);
  s.box.remove();
});

test('a screen that is closed hears no keys', async () => {
  const s = await screen();
  await s.press(2);
  s.box.remove();
  await s.key('Delete');
  assert.deepEqual(s.shown(), [1, 2, 3, 4, 5]);
});
