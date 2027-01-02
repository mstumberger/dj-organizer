import assert from 'node:assert/strict';
import { test } from 'node:test';

import { clock, levelFor, lineEvery, PART, paint, shape, unpack } from '../ui/js/wave.js';
import { WAVE_COLORS } from '../ui/js/wavecolors.js';

/** What `deck_wave` gives for a mono track, from the finest level up. */
function parts(samples) {
  let level = [...samples].map((v) => [v, v]);
  const levels = [];
  for (let l = 0; l < 8; l++) {
    levels.push(level);
    const next = [];
    for (let i = 0; i < level.length; i += 4) {
      const some = level.slice(i, i + 4);
      next.push([Math.min(...some.map((c) => c[0])), Math.max(...some.map((c) => c[1]))]);
    }
    level = next;
  }
  const hex = (n, bytes) => Buffer.from(bytes === 2 ? [n & 255, n >> 8 & 255] : [n]).toString('hex');
  return (l, i) => {
    const some = levels[l].slice(i * PART, (i + 1) * PART);
    return unpack(some.map(([lo, hi]) => {
      const peak = Math.max(Math.abs(lo), Math.abs(hi)) >> 7;
      return hex(lo, 2) + hex(hi, 2) + hex(Math.min(255, peak), 1).repeat(3);
    }).join(''));
  };
}

const TRACK = 300_000;
const CLICK = 123_457;
const samples = new Int16Array(TRACK);
samples[CLICK] = 30_000;
const click = parts(samples);

test('a column says both ends and the bands', () => {
  const p = unpack('00800100' + '0a14ff' + 'ffffff7f' + '000102');
  assert.deepEqual([p.count, [...p.lo], [...p.hi], [...p.bands]], [2, [-32768, -1], [1, 32767], [10, 20, 255, 0, 1, 2]]);
  assert.equal(unpack('').count, 0);
});

test('a click is drawn where its sample is, at every zoom', () => {
  const [width, height] = [900, 60];
  for (let f = TRACK / width; f > 1 / 16; f /= 1.4) {
    const from = Math.round((CLICK - 400 * f) / f);
    const s = shape(from, width, f, click);
    assert.equal(s.missing, false);
    for (const colored of [true, false]) {
      const pixels = new Uint32Array(width * height);
      paint(pixels, height, s, f, colored);
      // Its top row but a few: only the click is that high.
      const row = pixels.subarray(8 * width, 9 * width);
      const hit = [...row.keys()].filter((x) => row[x]);
      const wanted = CLICK / f - from;
      assert.ok(hit.length > 0, `nothing at ${f}`);
      // One sample wide, and one pixel either way.
      assert.ok(hit[0] >= wanted - Math.max(1, 1 / f) - 1 && hit.at(-1) <= wanted + Math.max(1, 1 / f) + 1, `${f}: ${hit} is not at ${wanted}`);
      const middle = (hit[0] + hit.at(-1)) / 2;
      assert.ok(Math.abs(middle - wanted) <= 1, `${f}: ${middle} instead of ${wanted}`);
    }
  }
});

test('moving along paints the same as painting at once', () => {
  for (const f of [0.3, 1, 3.7, 90, 333]) {
    const all = shape(100, 200, f, click);
    const [a, b] = [shape(100, 77, f, click), shape(177, 123, f, click)];
    assert.deepEqual([...all.lo], [...a.lo, ...b.lo]);
    assert.deepEqual([...all.hi], [...a.hi, ...b.hi]);
  }
});

test('outside the track is empty, and a part that is not here comes from a coarser one', () => {
  const s = shape(-50, 100, 1000, click);
  assert.ok([...s.lo.subarray(0, 50)].every((v) => v === 1));
  assert.ok([...s.lo.subarray(50)].every((v) => v < 1));
  assert.ok([...shape(400, 10, 1000, click).lo].every((v) => v === 1));
  const f = 20;
  const some = shape(Math.round(CLICK / f) - 50, 100, f, (l, i) => (l >= 4 ? click(l, i) : null));
  assert.equal(some.missing, true);
  assert.ok(Math.max(...some.hi) > 0.9);
  assert.equal(shape(0, 10, 5, () => null).missing, true);
});

test('there are 1 to 4 columns for a pixel', () => {
  assert.deepEqual([0.1, 1, 3.9, 4, 15, 16, 64, 16384, 1e6].map(levelFor), [0, 0, 0, 1, 1, 2, 3, 7, 7]);
  assert.deepEqual([40, 7, 6, 1, 0.5].map((w) => lineEvery(w)), [1, 1, 4, 8, 16]);
});

test('the clock runs with the tempo, does not tremble, and goes round in a loop', () => {
  const c = clock();
  const view = { serial: 1, playing: true, tempo: 1.1, heard: 10, loop: null };
  c.sync(view, 100);
  assert.ok(Math.abs(c.now(100.1) - 10.11) < 1e-9);
  c.sync({ ...view, heard: 10.12 }, 100.1);
  assert.ok(Math.abs(c.now(100.1) - 10.111) < 1e-9);
  c.sync({ ...view, heard: 50 }, 100.2);
  assert.equal(c.now(100.2), 50);
  c.sync({ ...view, heard: 50, loop: { on: true, start: 48, end: 50.055 } }, 100.3);
  assert.ok(Math.abs(c.now(100.4) - 48.055) < 1e-9);
  c.sync({ ...view, playing: false, heard: 7 }, 100.4);
  assert.equal(c.now(105), 7);
});

test('loud music with all bands near full scale shows all three colours inside the shape of the samples', () => {
  const [width, height, f] = [400, 120, 500];
  const loud = () => unpack(Array.from({ length: PART }, (_, i) => {
    const swing = 200 + (i * 37) % 55;
    return `0084ff7b${[swing, swing - 5, swing - 10].map((v) => v.toString(16).padStart(2, '0')).join('')}`;
  }).join(''));
  const pixels = new Uint32Array(width * height);
  paint(pixels, height, shape(0, width, f, loud), f, true);
  const amount = new Map();
  pixels.forEach((p) => amount.set(p, (amount.get(p) ?? 0) + 1 / pixels.length));
  const share = (color) => amount.get((0xff000000 | parseInt(color.slice(5, 7) + color.slice(3, 5) + color.slice(1, 3), 16)) >>> 0) ?? 0;
  for (const color of Object.values(WAVE_COLORS)) assert.ok(share(color) > 0.12, `${color}: ${share(color)}`);
  assert.ok(share(WAVE_COLORS.high) < 0.45);
  // The outer shape: 31743 of 32768 up and down, so 2 rows stay empty at both ends.
  assert.ok(pixels[1 * width + 9] === 0 && pixels[3 * width + 9] !== 0);
});
