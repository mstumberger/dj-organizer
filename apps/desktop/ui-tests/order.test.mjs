import assert from 'node:assert/strict';
import { test } from 'node:test';
import { choose, gather, insert, pull, replace, same, step, target, without } from '../ui/js/order.js';

const set = [1, 2, 3, 4, 5];

test('one or more tracks move to a place together', () => {
  assert.deepEqual(gather(set, [2], 4), [1, 3, 4, 2, 5]);
  assert.deepEqual(gather(set, [4], 1), [1, 4, 2, 3, 5]);
  assert.deepEqual(gather(set, [5, 2], 0), [2, 5, 1, 3, 4]);
  assert.deepEqual(gather(set, [1, 3], 5), [2, 4, 5, 1, 3]);
  // On itself nothing changes.
  for (const gap of [2, 3]) assert.ok(same(gather(set, [3], gap), set));
  assert.ok(same(gather(set, [2, 3], 2), set));
});

test('a key moves them one step, and no further than the ends', () => {
  assert.deepEqual(step(set, [3], -1), [1, 3, 2, 4, 5]);
  assert.deepEqual(step(set, [3], 1), [1, 2, 4, 3, 5]);
  assert.deepEqual(step(set, [2, 3], 1), [1, 4, 2, 3, 5]);
  assert.deepEqual(step(set, [2, 3], -1), [2, 3, 1, 4, 5]);
  assert.ok(same(step(set, [1], -1), set) && same(step(set, [5], 1), set));
  assert.equal(step(set, [], 1), set);
});

test('a track from the search replaces, changes places, comes in or moves', () => {
  assert.deepEqual(replace(set, 9, 1), [1, 9, 3, 4, 5]);
  assert.deepEqual(replace(set, 4, 1), [1, 4, 3, 2, 5]);
  assert.ok(same(replace(set, 2, 1), set));
  assert.deepEqual(insert(set, 9, 0), [9, ...set]);
  assert.deepEqual(insert(set, 9, 5), [...set, 9]);
  assert.deepEqual(insert(set, 1, 3), [2, 3, 1, 4, 5]);
  assert.deepEqual(set, [1, 2, 3, 4, 5]);
});

test('the pointer is between two rows, or on one that can be replaced', () => {
  const rows = [{ top: 0, bottom: 40 }, { top: 44, bottom: 84 }, { top: 200, bottom: 240 }];
  const at = (y, onto) => target(rows, y, onto);
  assert.deepEqual([at(-50), at(10), at(30), at(70), at(150), at(500)].map((t) => t.gap), [0, 0, 1, 2, 2, 3]);
  assert.deepEqual(at(20, true), { row: 0 });
  assert.deepEqual(at(64, true), { row: 1 });
  assert.deepEqual(at(4, true), { gap: 0 });
  assert.deepEqual(at(80, true), { gap: 2 });
});

test('the page scrolls at its edges only', () => {
  assert.equal(pull(300, 100, 700), 0);
  assert.ok(pull(110, 100, 700) < 0 && pull(690, 100, 700) > 0);
  assert.ok(pull(101, 100, 700) < pull(140, 100, 700));
  assert.equal(pull(-900, 100, 700), pull(99, 100, 700));
});

test('removed tracks leave the others as they are, and the next one takes the place', () => {
  assert.deepEqual(without(set, [3]), { left: [1, 2, 4, 5], next: 4 });
  assert.deepEqual(without(set, [4, 2]), { left: [1, 3, 5], next: 3 });
  assert.deepEqual(without(set, [4, 5]), { left: [1, 2, 3], next: 3 });
  assert.deepEqual(without(set, set), { left: [], next: null });
});

test('a press selects one more or lets it go, Shift selects all up to it', () => {
  const press = (picked, i, last, range) => [...choose(set, new Set(picked), i, last, range)].sort();
  assert.deepEqual(press([], 1, null, false), [2]);
  assert.deepEqual(press([2, 4], 1, 4, false), [4]);
  // Down and up, and what was selected before stays.
  assert.deepEqual(press([2], 3, 2, true), [2, 3, 4]);
  assert.deepEqual(press([4], 1, 4, true), [2, 3, 4]);
  assert.deepEqual(press([1, 4], 4, 4, true), [1, 4, 5]);
  // The one pressed before is not in the set any more: a press like any other.
  assert.deepEqual(press([], 2, 99, true), [3]);
  assert.deepEqual(press([], 2, null, true), [3]);
});
