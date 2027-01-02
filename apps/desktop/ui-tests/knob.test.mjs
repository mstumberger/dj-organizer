// node --test apps/desktop/ui-tests/*.mjs  (no packages needed)

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { arc, dragged, tidy, wheelSteps } from '../ui/js/knob.js';

const notch = (up, shift = false) => ({
  wheelDeltaX: shift ? up * 120 : 0, wheelDeltaY: shift ? 0 : up * 120, deltaX: shift ? -up * 53 : 0, deltaY: shift ? 0 : -up * 53, deltaMode: 0,
});

test('one notch is one step, up is more, also sideways with Shift', () => {
  const steps = wheelSteps();
  assert.deepEqual([notch(1), notch(1), notch(-1), notch(1, true), notch(-1, true)].map(steps), [1, 1, -1, 1, -1]);
});

test('small movements of a fine wheel add up and never jump', () => {
  const steps = wheelSteps();
  const small = { wheelDeltaX: 0, wheelDeltaY: 15, deltaX: 0, deltaY: -6.6, deltaMode: 0 };
  const got = Array.from({ length: 24 }, () => steps(small));
  assert.equal(got.reduce((a, b) => a + b), 3);
  assert.ok(Math.max(...got) === 1);
  assert.equal(steps({ ...small, wheelDeltaY: 120000 }), 5);
  assert.equal(steps({ deltaX: 0, deltaY: 0, deltaMode: 0 }), 0);
});

test('without the old numbers the plain ones are used', () => {
  const steps = wheelSteps();
  assert.equal(steps({ deltaX: 0, deltaY: -3, deltaMode: 1 }), 1);
  assert.equal(steps({ deltaX: 0, deltaY: 100, deltaMode: 0 }), -1);
});

test('a drag goes up and right, and Shift in the middle does not jump', () => {
  const range = { min: 0, max: 2 };
  let v = dragged(1, 0, -50, false, range);
  assert.equal(v, 1.5);
  const next = dragged(v, 0, -1, true, range);
  assert.ok(Math.abs(next - v - 0.001) < 1e-9);
  assert.ok(dragged(1, 10, 0, false, range) > 1);
  assert.equal(dragged(1, 0, 900, false, range), 0);
});

test('a hundred steps up and down come back to exactly the middle', () => {
  const range = { min: -16, max: 16 };
  let v = 0;
  for (let i = 0; i < 40; i++) v = tidy(v + 0.32, range);
  for (let i = 0; i < 40; i++) v = tidy(v - 0.32, range);
  assert.equal(v, 0);
  assert.equal(tidy(99, range), 16);
});

test('the arc starts at the default and is empty there', () => {
  assert.equal(arc(0.5, 0.5), '');
  assert.match(arc(0.5, 1), /^M24.00 4.00A/);
  assert.match(arc(0.2, 0.5), /24.00 4.00$/);
});
