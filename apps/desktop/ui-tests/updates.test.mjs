// The window about new versions, without a browser: node --test apps/desktop/ui-tests/updates.test.mjs

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { rust } from './page.mjs';

const offer = { version: '1.0.3', notes: '- <b>New</b> pads', bytes: 31_500_000, why_not: null };
const base = { version: '1.0.2', on: true, auto: true, newer: null, offer: null, password: true, installed: null, page: 'https://github.com/x', news: null };
const calls = [];
/** What Rust answers: a value, or a function of the arguments. */
let answers = {};
let progress = null;
rust((cmd, args) => {
  calls.push([cmd, args]);
  const answer = answers[cmd];
  return structuredClone(typeof answer === 'function' ? answer(args) : answer ?? null);
});
const { invoke } = globalThis.__TAURI__.core;
globalThis.__TAURI__.core.invoke = (name, all) => {
  if (all.cmd === 'update_install') progress = all.onProgress.onmessage;
  return invoke(name, all);
};
const { app } = await import('../ui/js/app.js');
const { startUpdates } = await import('../ui/js/updates.js');
const { keepSet } = await import('../ui/js/sets.js');
app.state = { home: '/DJ', home_exists: true, tracks: 0 };
test.after(() => setImmediate(() => process.exit()));

const bar = document.getElementById('about');
const settle = async () => {
  for (let i = 0; i < 20; i++) await null;
};
const walk = (el) => [el, ...el.children.flatMap(walk)];
const dialogs = () => document.body.children.filter((c) => c.getAttribute('aria-label') && c.textContent.includes('dj-organizer'));
const text = () => dialogs().map((d) => d.textContent).join('\n');
const buttons = () => dialogs().flatMap(walk).filter((c) => c.getAttribute('type') === 'button');
async function press(label) {
  const button = buttons().find((b) => b.textContent === label);
  assert.ok(button, `no button "${label}" in: ${text()}`);
  button.dispatchEvent(new Event('click'));
  await settle();
}
const asked = (cmd) => calls.filter((c) => c[0] === cmd);
async function start(more) {
  dialogs().forEach((d) => d.close());
  calls.length = 0;
  answers = { update: base, update_check: base, ...more };
  await startUpdates();
  await settle();
}
async function open() {
  bar.dispatchEvent(new Event('click'));
  await settle();
}

test('the left bar says the version, and a newer one', async () => {
  await start({});
  assert.equal(bar.textContent, 'Version 1.0.2');
  assert.deepEqual(asked('update_check'), [['update_check', { daily: true }]]);
  await start({ update_check: { ...base, newer: '1.0.3', offer } });
  assert.equal(bar.textContent, 'Version 1.0.3 is available');
  // Nothing opens by itself.
  assert.equal(dialogs().length, 0);
});

test('a program without updates never asks', async () => {
  await start({ update: { ...base, on: false } });
  assert.equal(asked('update_check').length, 0);
  await open();
  assert.ok(!buttons().some((b) => b.textContent === 'Check for updates'));
});

test('a check by hand shows its result', async () => {
  await start({});
  await open();
  await press('Check for updates');
  assert.match(text(), /You have the newest version/);
  answers.update_check = () => {
    throw 'The update server cannot be reached.';
  };
  await press('Check for updates');
  assert.match(text(), /cannot be reached/);
  assert.doesNotMatch(text(), /You have the newest/);
});

test('the notes are text, and Later closes', async () => {
  await start({ update_check: { ...base, newer: '1.0.3', offer } });
  await open();
  assert.ok(text().includes('- <b>New</b> pads'));
  assert.ok(text().includes('32 MB'));
  await press('Later');
  assert.equal(dialogs().length, 0);
  assert.equal(asked('update_install').length, 0);
});

test('without permission to install there is only the link', async () => {
  await start({ update_check: { ...base, newer: '1.0.3', offer: { ...offer, why_not: 'Download it by hand.' } } });
  await open();
  assert.match(text(), /Download it by hand/);
  assert.ok(text().includes(base.page));
  assert.ok(!buttons().some((b) => b.textContent === 'Update'));
  await press('Open the release page');
  assert.equal(asked('update_page').length, 1);
});

test('a version known from an earlier start is asked for again', async () => {
  const known = { ...base, newer: '1.0.3' };
  await start({ update: known, update_check: (a) => (a.daily ? known : { ...known, offer }) });
  await open();
  assert.equal(asked('update_check').length, 2);
  assert.ok(buttons().some((b) => b.textContent === 'Update'));
});

test('the download shows its progress, can be cancelled and cannot be closed', async () => {
  let end;
  await start({ update: { ...base, newer: '1.0.3', offer }, update_check: { ...base, newer: '1.0.3', offer }, update_install: () => new Promise((resolve) => (end = resolve)) });
  // A promise cannot be copied.
  globalThis.structuredClone = ((copy) => (x) => (x instanceof Promise ? x : copy(x)))(globalThis.structuredClone);
  await open();
  await press('Update');
  assert.equal(asked('update_install')[0][1].version, '1.0.3');
  progress({ step: 'Downloading', done: 10_000_000, total: 31_500_000 });
  assert.match(text(), /10 of 32 MB/);
  const escape = new Event('cancel', { cancelable: true });
  dialogs()[0].dispatchEvent(escape);
  assert.equal(escape.defaultPrevented, true);
  await press('Cancel');
  assert.equal(asked('update_cancel').length, 1);
  end({ cancelled: true });
  await settle();
  assert.ok(buttons().some((b) => b.textContent === 'Update'));
});

test('while the system installs there is no button', async () => {
  let end;
  await start({ update_check: { ...base, newer: '1.0.3', offer }, update_install: () => new Promise((resolve) => (end = resolve)) });
  await open();
  await press('Update');
  progress({ step: 'Installing', done: 0, total: 0 });
  assert.match(text(), /Type your password/);
  assert.equal(buttons().length, 0);
  end({ restarts: true });
  await settle();
  assert.match(text(), /new version is starting/);
  assert.equal(buttons().length, 0);
  // For the next test: the program would have ended here.
  dialogs()[0].close();
});

test('a refusal is shown with its reason and can be repeated', async () => {
  const full = { ...base, newer: '1.0.3', offer };
  await start({ update: full, update_check: full, update_install: () => {
    throw 'Music is playing. Stop it first, then update.';
  } });
  await open();
  await press('Update');
  assert.match(text(), /Music is playing/);
  answers.update_install = { saved: '/home/x/Downloads/a.deb', why: 'Not confirmed.', command: 'sudo apt install ./a.deb' };
  await press('Update');
  for (const part of ['Not confirmed.', '/home/x/Downloads/a.deb', 'sudo apt install ./a.deb']) assert.ok(text().includes(part), part);
  // Installed, but music plays: it waits for a restart.
  answers.update = { ...full, installed: '1.0.3' };
  answers.update_install = { waits: 'Music is playing.' };
  await press('Try again');
  assert.equal(bar.textContent, 'Restart for version 1.0.3');
  answers.update_restart = { restarts: true };
  await press('Restart now');
  assert.equal(asked('update_restart').length, 1);
  dialogs()[0].close();
});

test('the switch is sent', async () => {
  await start({ update_auto: { ...base, auto: false } });
  await open();
  const box = dialogs().flatMap(walk).find((c) => c.getAttribute('type') === 'checkbox');
  assert.equal(box.checked, true);
  box.checked = false;
  box.dispatchEvent(new Event('change'));
  await settle();
  assert.deepEqual(asked('update_auto'), [['update_auto', { on: false }]]);
});

test('after the update the news is told once and the open set is back', async () => {
  const now = { slots: [{ id: 5 }], kept: [{ id: 5, position: 1 }], minutes: 30 };
  await start({ update: { ...base, news: { updated: true, notes: '- <i>Pads</i>' } }, kept_set: { home: '/DJ', name: 'Friday', now } });
  assert.ok(text().includes('dj-organizer is now version 1.0.2') || dialogs()[0].getAttribute('aria-label').includes('now version 1.0.2'));
  assert.ok(text().includes('- <i>Pads</i>'));
  assert.equal(asked('update_seen').length, 1);
  const kept = keepSet();
  assert.deepEqual([kept.home, kept.name, kept.now.slots, kept.now.kept, kept.now.minutes], ['/DJ', 'Friday', now.slots, now.kept, 30]);
  // What an older version did not know has its usual value.
  assert.equal(kept.now.step, 3);
});

test('a set of another master folder is not brought back', async () => {
  await start({ kept_set: { home: '/other', name: 'Other', now: { slots: [{ id: 9 }] } } });
  assert.equal(keepSet().name, 'Friday');
});
