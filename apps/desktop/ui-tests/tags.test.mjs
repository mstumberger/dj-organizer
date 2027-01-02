import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';

import { rust } from './page.mjs';

const TAGS = [
  { id: 1, name: 'Schranz', own: true, tracks: 2, suggested: 0 },
  { id: 2, name: 'Hip Hop', own: true, tracks: 1, suggested: 0 },
  { id: 3, name: 'Acid', own: false, tracks: 0, suggested: 3 },
  { id: 4, name: 'Rave', own: false, tracks: 0, suggested: 9 },
];
let has = {};
const sent = [];
rust((cmd, args) => {
  if (cmd === 'tags_of') return has;
  if (cmd === 'tag_set') sent.push(args);
  if (cmd === 'tag_create') {
    TAGS.push({ id: 5, name: args.name.trim(), own: true, tracks: 0, suggested: 0 });
    sent.push(args);
  }
  if (cmd.startsWith('tag')) return TAGS;
  // Not asked by the dialog, only by the mixer at the start.
  return new Promise(() => {});
});
const { tagDialog } = await import('../ui/js/tags.js');
test.after(() => setImmediate(() => process.exit()));

const list = () => document.body.all('tagging')[0].children;
const text = () => list().map((li) => li.textContent);

test('the chosen tracks get a tag or lose it, all at once', async () => {
  has = { 1: { has: 2, suggested: 0 }, 2: { has: 3, suggested: 0 }, 3: { has: 0, suggested: 1 } };
  const done = tagDialog([7, 8, 9], 'x');
  await sleep(5);
  // A tag nobody accepted is listed only when it is suggested for one of these tracks.
  assert.deepEqual(text(), ['Schranz2 of 3', 'Hip Hop', 'Acidsuggested for 1']);
  const boxes = list().map((li) => li.children[0].children[0]);
  assert.deepEqual(boxes.map((b) => b.indeterminate), [true, false, false]);

  boxes[0].checked = true;
  boxes[0].dispatchEvent(new Event('change'));
  await sleep(5);
  list()[1].children[0].children[0].checked = false;
  list()[1].children[0].children[0].dispatchEvent(new Event('change'));
  await sleep(5);
  assert.deepEqual(sent, [{ tag: 1, ids: [7, 8, 9], on: true }, { tag: 2, ids: [7, 8, 9], on: false }]);
  document.body.children.at(-1).close();
  await done;
  assert.equal(document.body.all('tagging').length, 0);
});

test('a new tag is made and given; a name that exists is only given', async () => {
  sent.length = 0;
  tagDialog([7], 'DYEN - Breakdown');
  await sleep(5);
  const form = document.body.children.at(-1).children[1].children[1];
  const add = async (name) => {
    form.children[0].value = name;
    form.dispatchEvent(new Event('submit', { cancelable: true }));
    await sleep(10);
  };
  await add('Peak time');
  assert.deepEqual(sent, [{ name: 'Peak time' }, { tag: 5, ids: [7], on: true }]);
  sent.length = 0;
  await add(' hip hop ');
  assert.deepEqual(sent, [{ tag: 2, ids: [7], on: true }]);
});
