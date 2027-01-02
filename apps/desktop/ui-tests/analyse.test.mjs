// Analysing the track of a deck, with a stand-in for Rust that ends an analysis when the test says so.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';

import { rust } from './page.mjs';

const view = () => ({ serial: 0, seconds: 0, heard: 0, tempo: 1, playing: false, gain: 1, eq: [1, 1, 1], level: 0, bpm: null, loop: null, loop_in: null, click: 0, grid_changed: false, grid_saved: true, taps: 0, cues: 0, first_beat: null });
const player = { decks: [view(), view()], crossfader: 0.5, master: 0.8, mix: null, problem: null, midi: { ports: [], learning: null, revision: 1, loads: [0, 0] } };
const tracks = [null, null];
const calls = [];
const running = [];
rust((cmd, args) => {
  calls.push([cmd, structuredClone(args)]);
  if (cmd === 'analyze') {
    if (running.length) {
      running.push(args);
      return { queued: true, waiting: running.length - 1 };
    }
    running.push(args);
    return new Promise((resolve) => (running.end = resolve));
  }
  if (cmd === 'deck_load') {
    tracks[args.deck] = { id: args.id, title: `T${args.id}`, artist: '', file: 'a.wav', bpm: null, key: null };
    player.decks[args.deck] = { ...view(), serial: args.id };
  }
  if (cmd === 'deck_info') return { serial: player.decks[args.deck].serial, track: structuredClone(tracks[args.deck]), seconds: 100, bytes: 1, cut: false, rate: 1, frames: 1, wave: [] };
  if (cmd === 'mixer_choices') return { beats: 32, seconds: 15, hold: 0.25, bass_swap: true, bands: true, linked: true, moves: 0.375 };
  if (cmd === 'midi') return { ports: [], pickup: true, bindings: [], revision: 1 };
  return structuredClone(player);
});
const { loadDeck } = await import('../ui/js/decks.js');
const { analyse } = await import('../ui/js/analyse.js');
test.after(() => setImmediate(() => process.exit()));

const every = (el) => [el, ...el.children.flatMap(every)];
const box = document.getElementById('decks');
const line = (d) => box.all('nogrid')[d];
const said = (d) => line(d).children[0].textContent;
const [once, ranged] = [(d) => line(d).children[1], (d) => line(d).children[2]];
const click = async (el) => {
  el.dispatchEvent(new Event('click'));
  await sleep(5);
};
/** Ends the running analysis; `found`: the grid it gave deck A. */
async function end(found, more = {}) {
  if (found) {
    player.decks[0] = { ...player.decks[0], bpm: 150, first_beat: 0 };
    tracks[0] = { ...tracks[0], bpm: 150, key: '8A' };
  }
  running.length = 0;
  running.end({ queued: false, done: found ? 1 : 0, total: 1, failed: [], cancelled: false, ...more });
  await sleep(20);
}

test('a deck without a grid offers the analysis, says how it goes and reads the track again', async () => {
  assert.equal(line(0).hidden, true);
  await loadDeck(0, { id: 1 });
  await sleep(20);
  assert.deepEqual([line(0).hidden, said(0), once(0).disabled, line(1).hidden], [false, 'No beat grid yet.', false, true]);

  await click(once(0));
  assert.deepEqual(calls.findLast(([c]) => c === 'analyze')[1], { ids: [1] });
  assert.deepEqual([said(0), once(0).disabled, ranged(0).disabled], ['Analysing...', true, true]);
  const asked = () => calls.filter(([c]) => c === 'deck_info').length;
  const before = asked();
  await end(true);
  assert.equal(line(0).hidden, true);
  assert.ok(asked() > before);
  assert.ok(every(box).some((el) => el.getAttribute('class') === 'key' && el.textContent === '8A'), 'the new key');
});

test('a track behind another analysis waits, and one without a grid at the end is said to have none', async () => {
  await loadDeck(0, { id: 2 });
  await sleep(20);
  analyse({ ids: [50] });
  await click(once(0));
  assert.deepEqual([said(0), once(0).disabled], ['Waiting for the analysis...', true]);
  await end(false);
  assert.equal(said(0), 'The analysis found no beat grid. Try a BPM range, or Tap under Grid.');
  assert.deepEqual([once(0).hidden, ranged(0).disabled], [true, false]);

  // One that was stopped found nothing out.
  await loadDeck(0, { id: 3 });
  await sleep(20);
  await click(once(0));
  await end(false, { cancelled: true });
  assert.deepEqual([said(0), once(0).hidden], ['No beat grid yet.', false]);
});

test('an analysis started elsewhere counts too, and a mix preview hides the line', async () => {
  analyse({ all: false, folder: null, from: 80, to: 200 });
  await sleep(5);
  assert.equal(said(0), 'Analysing...');
  await end(false);
  player.mix = { running: true, from: 0, to: 1, total: 2, skipped: [], loading: true };
  await click(every(box).find((el) => el.textContent === 'Stop' && el.tagName === 'BUTTON'));
  assert.equal(line(0).hidden, true);
});
