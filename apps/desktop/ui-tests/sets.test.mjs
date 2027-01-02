// node --test apps/desktop/ui-tests/
import assert from 'node:assert/strict';
import test from 'node:test';
import { addPoint, edges, movePoint, preset, PRESETS, removePoint } from '../ui/js/flow.js';
import { lengths, seconds, touch } from '../ui/js/length.js';

const near = (a, b) => assert.ok(Math.abs(a - b) < 1e-9, `${a} is not ${b}`);

test('60 minutes at 3:00 are 20 tracks, whichever two are given', () => {
  const each = { minutes: 60, tracks: null, each: 180, given: ['minutes', 'each'] };
  assert.equal(lengths(each, 300).tracks, 20);
  assert.equal(lengths({ ...each, minutes: null, tracks: 20, given: ['tracks', 'each'] }, 300).minutes, 60);
  const time = lengths({ ...each, tracks: 20, given: ['minutes', 'tracks'] }, 300);
  assert.deepEqual([time.each, time.worked], [180, 'each']);
});

test('whole tracks use the mean length', () => {
  const whole = { minutes: 60, tracks: null, each: null, given: ['each', 'minutes'] };
  assert.equal(lengths(whole, 360).tracks, 10);
  assert.equal(lengths(whole, 0).tracks, 12);
  assert.equal(lengths({ ...whole, tracks: 10, given: ['minutes', 'tracks'] }, 360).minutes, 60);
  assert.equal(lengths({ ...whole, minutes: NaN }, 360).tracks, null);
});

test('the value typed longest ago is worked out', () => {
  assert.deepEqual(touch(['minutes', 'each'], 'tracks'), ['each', 'tracks']);
  assert.deepEqual(touch(['minutes', 'each'], 'minutes'), ['each', 'minutes']);
});

test('times are read as minutes and seconds', () => {
  assert.deepEqual(['3:00', '3', ' 2:05 ', '0:30'].map(seconds), [180, 180, 125, 30]);
  assert.deepEqual(['', 'x', '3:75', '0:05', '-3', '3:00:00'].map(seconds), Array(6).fill(null));
});

test('points stay in order, in range, and the ends at the ends', () => {
  const curve = [{ at: 0, value: 140 }, { at: 0.5, value: 150 }, { at: 1, value: 145 }];
  near(movePoint(curve, 1, 3, 151, 'bpm')[1].at, 0.99);
  assert.equal(movePoint(curve, 0, 0.4, 150, 'bpm')[0].at, 0);
  assert.equal(movePoint(curve, 1, 0.5, 9999, 'bpm')[1].value, 300);
  assert.equal(movePoint(curve, 1, 0.5, -3, 'energy')[1].value, 1);
  const more = addPoint(curve, 0.7, 149, 'bpm');
  assert.deepEqual([more.i, more.curve.length], [2, 4]);
  assert.equal(addPoint(curve, 0.5, 149, 'bpm'), null);
  assert.equal(removePoint(curve, 0), curve);
  assert.equal(removePoint(curve, 1).length, 2);
});

test('places start and end between their middles', () => {
  const sides = edges([{ at: 0.1 }, { at: 0.5 }, { at: 0.9 }]);
  [0, 0.2, 0.8, 1].forEach((side, i) => near(sides[i], side));
});

test('every preset is a curve the builder takes', () => {
  assert.equal(preset('steady', 140, 160), null);
  for (const [name] of PRESETS.slice(1)) {
    const { bpm, energy } = preset(name, 140, 160);
    for (const [curve, low, high] of [[bpm, 140, 160], [energy, 1, 10]]) {
      assert.equal(curve[0].at, 0);
      assert.equal(curve.at(-1).at, 1);
      assert.ok(curve.every((p, i) => p.value >= low && p.value <= high && (i === 0 || p.at > curve[i - 1].at)), name);
    }
  }
});
