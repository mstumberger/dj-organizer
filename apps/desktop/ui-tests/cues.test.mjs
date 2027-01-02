import assert from 'node:assert/strict';
import { test } from 'node:test';

import { rust } from './page.mjs';

rust(() => null);
const { colorOf, cuePads, drawParts, flagOf, nameOf, sayCue } = await import('../ui/js/cues.js');

const cue = (more) => ({ slot: 0, kind: null, at: 31.4, name: '', color: null, manual: true, sure: null, ...more });

test('a cue says what it is and where it comes from', () => {
  const found = cue({ kind: 'mix_in', name: 'Mix in', manual: false, sure: 0.9 });
  assert.equal(sayCue(found), 'Mix in at 0:31, found by the analysis (90% sure)');
  assert.equal(sayCue(cue({ slot: 2 })), 'Cue at 0:31');
  assert.equal(flagOf(cue({ slot: 2, name: 'Voice' })), 'C Voice');
  assert.equal(flagOf(cue({ slot: 7 })), 'H');
  assert.equal(nameOf(cue({ kind: 'drop' })), 'Drop');
  assert.equal(colorOf(cue({ color: 0x00ff })), '#0000ff');
  assert.notEqual(colorOf(cue({ kind: 'drop' })), colorOf(cue()));
  assert.match(colorOf(cue({ kind: 'what' })), /^#[0-9a-f]{6}$/);
});

test('the parts lie one after the other over the width of the track', () => {
  const drawn = [];
  const c = { clearRect() {}, fillRect: (...r) => drawn.push(r) };
  const canvas = { width: 200, height: 4, getContext: () => c };
  drawParts(canvas, [{ part: 'intro', start: 0, end: 50 }, { part: 'main', start: 50, end: 100 }], 100);
  assert.deepEqual(drawn, [[0, 0, 99, 4], [100, 0, 99, 4]]);
});

test('a pad goes to its cue, and its menu fits what is on it', () => {
  const sent = [];
  let usable = true;
  const pads = cuePads('B', { send: (action, value) => sent.push([action, value]), usable: () => usable });
  pads.show([cue({ slot: 1, kind: 'mix_in', name: 'Mix in' })]);
  const [first, second] = pads.el.children;
  assert.equal(pads.el.children.length, 8);
  assert.equal(second.dataset.midi, 'b.cue:2');
  assert.equal(second.lastChild.textContent, 'In');
  second.dispatchEvent(new Event('click'));
  assert.deepEqual(sent.pop(), ['pad', 1]);
  const labels = (pad) => pad.menuItems().map((item) => item[0]);
  assert.deepEqual(labels(first), ['Set a cue here', 'Bring back the automatic cues']);
  assert.ok(labels(second).includes('Use as Mix out') && !labels(second).includes('Use as Mix in'));
  second.menuItems().find((item) => item[0] === 'Loop 8 beats from here')[1]();
  assert.deepEqual(sent.pop(), ['pad_loop', { slot: 1, beats: 8 }]);
  usable = false;
  assert.deepEqual(labels(second), []);
  // The cue is gone again.
  pads.show([]);
  assert.match(second.title, /Empty/);
});
