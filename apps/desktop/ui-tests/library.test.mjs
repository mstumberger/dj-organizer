import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';

import { rust } from './page.mjs';

const ROWS = [3, 5, 8].map((id) => ({
  id, artist: 'Kiki', title: `Track ${id}`, file: `${id}.wav`, folder: 'music', review: null, wave: null, bpm: 128,
  key: '8A', key_source: 'detected', guess: false, energy: 5, seconds: 200, first_beat_ms: 0,
}));
const deck = { serial: 0, seconds: 0, heard: 0, tempo: 1, playing: false, gain: 1, eq: [1, 1, 1], level: 0, bpm: null, loop: null, loop_in: null, click: 0, grid_changed: false, grid_saved: true, taps: 0 };
const loads = [0, 0];
const loaded = [];
rust((cmd, args) => {
  if (cmd === 'deck_load') loaded.push([args.deck, args.id]);
  if (cmd === 'styles') return [{ id: 'hardtechno', name: 'Hard Techno', tracks: 3 }];
  if (cmd === 'tracks') return { rows: ROWS, total: ROWS.length };
  if (cmd === 'mixer_choices') return { beats: 32, seconds: 15, hold: 0.25, bass_swap: true, bands: true, linked: true, moves: 0.375 };
  if (cmd === 'midi') return { ports: [], pickup: true, bindings: [], revision: 1 };
  return { decks: [deck, deck], crossfader: 0.5, master: 0.8, mix: null, problem: null, midi: { ports: 1, learning: null, revision: 1, loads: [...loads] } };
});
const { app } = await import('../ui/js/app.js');
const { library } = await import('../ui/js/library.js');
// The page asks Rust again and again; the test ends anyway.
test.after(() => setImmediate(() => process.exit()));

test('the load button of a controller takes the track that is chosen in the library', async () => {
  app.state = { home_exists: true, tracks: 3, review: 0 };
  const view = document.getElementById('view');
  const screen = document.createElement('div');
  view.replaceChildren(screen);
  await library(screen);
  await sleep(20);
  const press = async (d) => {
    loads[d] += 1;
    // Longer than the page waits between two questions.
    await sleep(500);
  };
  await press(0);
  assert.deepEqual(loaded, [], 'nothing is chosen yet');
  assert.match(document.getElementById('messages').textContent, /Select a track/);

  const row = (title) => view.all('tr').find((r) => r.textContent.includes(title));
  row('Track 5').dispatchEvent(new Event('click'));
  await sleep(20);
  await press(1);
  assert.deepEqual(loaded, [[1, 5]]);
  row('Track 8').dispatchEvent(new Event('click'));
  await sleep(20);
  await press(0);
  assert.deepEqual(loaded, [[1, 5], [0, 8]]);

  view.replaceChildren();
  await press(0);
  assert.equal(loaded.length, 2, 'the list is gone');
});
