import assert from 'node:assert/strict';
import { test } from 'node:test';

import { rust } from './page.mjs';

const { folderOf } = await import('../ui/js/dom.js');
const { app } = await import('../ui/js/app.js');
const { usb } = await import('../ui/js/usb.js');

test('the folder of a file on both systems', () => {
  for (const [path, want] of [
    ['/a/b/c.m3u', '/a/b'],
    ['/c.m3u', '/'],
    ['/a\\b/c.m3u', '/a\\b'],
    ['D:\\Sets\\c.m3u8', 'D:\\Sets'],
    ['D:\\c.m3u8', 'D:\\'],
    ['\\\\nas\\music\\c.m3u8', '\\\\nas\\music'],
  ]) assert.equal(folderOf(path), want);
});

const stick = (more) => ({
  device: 'E:', name: 'E:', vendor: '', model: 'DJ', serial: '', bytes: 64e9, volumes: [],
  refused: null, no_eject: null, precious: null, needs_password: false, missing: null, ...more,
});

async function page(drive) {
  app.state = { home_exists: false };
  rust((cmd) => (cmd === 'usb_drives' ? { token: 1, drives: [drive] } : null));
  const box = document.createElement('div');
  await usb(box);
  return box;
}

const buttons = (el) => (el.words || !el.children.length ? [] : el.children.flatMap((c) => [c, ...buttons(c)]));

test('what Windows does itself is a disabled button with a sentence', async () => {
  const box = await page(stick({ refused: 'x', no_eject: 'x', missing: { format: 'Format it elsewhere', eject: 'Use Windows' } }));
  assert.match(box.textContent, /Eject.*Use Windows\./);
  assert.match(box.textContent, /Format it elsewhere\./);
  assert.doesNotMatch(box.textContent, /Never formatted|Cannot be ejected|or format one below/);
  const off = buttons(box).filter((b) => b.getAttribute('disabled') !== null).map((b) => b.textContent);
  assert.deepEqual(off, ['Eject', 'Format this stick for CDJs']);
});

test('elsewhere the buttons stay', async () => {
  const box = await page(stick({}));
  assert.match(box.textContent, /Format this stick for CDJs\.\.\./);
  assert.match(box.textContent, /or format one below/);
  // Only the button that waits for the typed name.
  const off = buttons(box).filter((b) => b.getAttribute('disabled') !== null).map((b) => b.textContent);
  assert.deepEqual(off, ['Erase and format']);
});
