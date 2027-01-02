// A playlist or the set on screen, exported as files.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';

import { rust } from './page.mjs';

Node.prototype.scrollIntoView ??= () => {};
const calls = [];
const track = (id) => ({ id, artist: '', title: `T${id}`, file: `${id}.wav`, seconds: 200, bpm: 150, key: '8A' });
const slot = (id) => ({ ...track(id), played: 180, energy: 5, reason: '', problem: '', at: 0 });
let saved = [3, 5];
let done = () => ({ folder: '/out/Friday', files: 2, left: [], list: null, warnings: [] });
const answers = {
  playlists: () => [{ id: 7, name: 'Friday', tracks: saved.length }],
  playlist: () => ({ id: 7, name: 'Friday', tracks: saved.map((id) => (id === 99 ? { id, gone: true } : track(id))) }),
  tags: () => [],
  saved_sets: () => [],
  set_sources: () => ({ total: 9, usable: 9, removed: 0, bpm: [140, 160], mean_seconds: 300, around: [] }),
  build_set: () => ({ slots: [5, 3].map(slot), line: null, left_out: 0, untrusted: 0 }),
  export_files: (a) => done(a),
  usb_drives: () => ({ token: 1, drives: [{ device: '/dev/sdx', name: 'sdx', vendor: '', model: '', serial: '', bytes: 1, refused: 'no', no_eject: null, precious: null, missing: null, volumes: [{ device: '/dev/sdx1', label: 'STICK', kind: 'vfat', bytes: 1, used: 0, mounts: [{ path: '/run/media/s', shown: '/run/media/s', rekordbox: false, stick: true }] }] }] }),
  player: () => ({ decks: [], crossfader: 0.5, master: 0.8, mix: null, problem: null, midi: { ports: [], learning: null, revision: 1, loads: [0, 0] } }),
  state: () => app.state,
};
rust((cmd, args) => {
  calls.push([cmd, structuredClone(args)]);
  const answer = answers[cmd]?.(args) ?? null;
  return answer instanceof Promise ? answer : structuredClone(answer);
});
const { app } = await import('../ui/js/app.js');
const { playlists } = await import('../ui/js/playlists.js');
const { usb } = await import('../ui/js/usb.js');
const { bringSet, keepSet, sets } = await import('../ui/js/sets.js');
test.after(() => setImmediate(() => process.exit()));

const went = [];
app.go = (name) => went.push(name);
app.state = { home: '/m', home_exists: true, tracks: 9, review: 0, notes: [] };

const every = (el) => [el, ...el.children.flatMap(every)];
const tag = (el, name) => every(el).filter((x) => x.tagName === name.toUpperCase());
const event = async (el, type) => {
  el.dispatchEvent(new Event(type, { cancelable: true }));
  await sleep(5);
};
const button = (el, text) => tag(el, 'button').find((b) => b.textContent === text);
const click = async (el, text) => {
  assert.ok(button(el, text), `no button ${text}`);
  await event(button(el, text), 'click');
};
const dialog = () => tag(document.body, 'dialog').at(-1);
const inputs = (type) => tag(dialog(), 'input').filter((i) => i.getAttribute('type') === type);
const submit = () => event(tag(dialog(), 'form')[0], 'submit');
const messages = () => document.getElementById('messages').textContent;
const last = (cmd) => calls.findLast(([c]) => c === cmd)?.[1];
const sent = () => calls.filter(([c]) => c === 'export_files').length;
async function show(screen) {
  const box = document.createElement('div');
  document.body.append(box);
  await screen(box);
  await sleep(20);
  return box;
}

test('Playlists: the dialog, what is sent and what is said after', async () => {
  saved = [3, 99, 5];
  const box = await show(playlists);
  await click(box, 'Export...');
  assert.match(dialog().textContent, /^Export Friday/);
  assert.match(dialog().textContent, /rekordbox analyses the tracks itself/);
  const there = () => tag(dialog(), 'label').find((l) => l.textContent.startsWith('This folder on the rekordbox computer'));
  assert.equal(there().hidden, true);
  await submit();
  assert.match(dialog().textContent, /Choose a folder first\./);
  assert.equal(sent(), 0);

  const [folder] = inputs('text');
  folder.value = ' /out ';
  await submit();
  assert.deepEqual(last('export_files'), { ids: [3, 99, 5], name: 'Friday', to: '/out', rekordbox: false, numbered: true, there: null });
  assert.equal(tag(document.body, 'dialog').length, 0);
  assert.match(messages(), /2 files in \/out\/Friday/);
  assert.doesNotMatch(messages(), /rekordbox/);

  done = () => ({ folder: '/out/Friday (2)', files: 1, list: '/out/Friday (2)/Friday.m3u8', warnings: ['A folder named Friday was there already and was left alone.'], left: Array.from({ length: 10 }, (_, i) => ({ name: `L${i}`, why: 'gone' })) });
  await click(box, 'Export...');
  await event(inputs('radio')[1], 'change');
  assert.equal(there().hidden, false);
  tag(there(), 'input')[0].value = 'E:\\Friday';
  inputs('text')[0].value = '/out';
  inputs('checkbox')[0].checked = false;
  await submit();
  assert.deepEqual(last('export_files'), { ids: [3, 99, 5], name: 'Friday', to: '/out', rekordbox: true, numbered: false, there: 'E:\\Friday' });
  assert.match(messages(), /1 file in \/out\/Friday \(2\).*left alone.*10 tracks left out:.*L0: gone.*L7: gone.*and 2 more.*turn on Auto Analysis, then File > Import > Import Playlist, and choose Friday\.m3u8\./s);
  assert.doesNotMatch(messages(), /L8/);
  box.remove();
});

test('Cancel stops the export and nothing else', async () => {
  saved = [3];
  let end;
  done = () => new Promise((resolve) => (end = resolve));
  const box = await show(playlists);
  await click(box, 'Export...');
  inputs('text')[0].value = '/out';
  await submit();
  await click(document.getElementById('jobs'), 'Cancel');
  assert.deepEqual(last('cancel'), { what: 'files' });
  end({ cancelled: true });
  await sleep(5);
  assert.match(messages(), /Export stopped\. Nothing of it was left in the folder\./);
  box.remove();
  done = () => ({ folder: '/out/Set', files: 2, left: [], list: null, warnings: [] });
});

test('Go to USB sticks ticks the list there and exports no files', async () => {
  saved = [3, 5];
  const box = await show(playlists);
  const before = sent();
  await click(box, 'Export...');
  await click(dialog(), 'Go to USB sticks');
  assert.deepEqual([went.at(-1), sent()], ['usb', before]);
  box.remove();
  const sticks = await show(usb);
  assert.equal(tag(sticks, 'input').find((i) => i.getAttribute('type') === 'checkbox').checked, true);
  sticks.remove();
});

test('Set builder: the set as shown, also unsaved; a stick only for one that is saved like this', async () => {
  const builder = await show(sets);
  await event(builder.all('recipe')[0], 'submit');
  await click(builder, 'Export...');
  assert.match(dialog().textContent, /^Export Set/);
  assert.equal(button(dialog(), 'Go to USB sticks'), undefined);
  inputs('text')[0].value = '/out';
  await submit();
  assert.deepEqual([last('export_files').ids, last('export_files').name], [[5, 3], 'Set']);
  builder.remove();

  const kept = structuredClone(keepSet());
  kept.now.saved = { id: 7, name: 'Friday', gone: 0, over: false };
  bringSet(kept);
  const opened = await show(sets);
  for (const [list, offered] of [[[3, 5], false], [[5, 3], true]]) {
    saved = list;
    await click(opened, 'Export...');
    assert.match(dialog().textContent, /^Export Friday/);
    assert.equal(Boolean(button(dialog(), 'Go to USB sticks')), offered, String(list));
    await click(dialog(), 'Cancel');
  }
  opened.remove();
});
