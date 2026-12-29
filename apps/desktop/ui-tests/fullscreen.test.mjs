// The keys of full screen, without a window: node --test apps/desktop/ui-tests/fullscreen.test.mjs

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';

import { rust } from './page.mjs';

rust(() => null);
const { escape, f11 } = await import('../ui/js/fullscreen.js');
const { drag } = await import('../ui/js/drag.js');
const { setKey } = await import('../ui/js/setkeys.js');
test.after(() => setImmediate(() => process.exit()));

const key = (name, more = {}) => ({ key: name, target: target(), ...more });

/** A stand-in for the element that has the focus. */
function target({ type, value, editorField = false } = {}) {
  return { type, value, matches: () => editorField };
}

const full = { on: true, open: false };

test('F11 alone switches', () => {
  assert.equal(f11(key('F11')), true);
});

test('F11 switches in a text field too', () => {
  assert.equal(f11(key('F11', { target: target({ type: 'text', value: 'a' }) })), true);
});

test('F11 with a modifier belongs to someone else', () => {
  for (const held of ['ctrlKey', 'altKey', 'metaKey', 'shiftKey']) {
    assert.equal(f11(key('F11', { [held]: true })), false, held);
  }
  assert.equal(f11(key('F1')), false);
});

test('Escape alone leaves full screen', () => {
  assert.equal(escape(key('Escape'), full), 'leave');
});

test('Escape in a normal window does nothing', () => {
  assert.equal(escape(key('Escape'), { on: false, open: false }), null);
  const editing = key('Escape', { target: target({ editorField: true }) });
  assert.equal(escape(editing, { on: false, open: false }), null);
});

test('a menu or a dialog takes Escape', () => {
  assert.equal(escape(key('Escape'), { on: true, open: true }), null);
});

test('Escape already used elsewhere does nothing more', () => {
  assert.equal(escape(key('Escape', { defaultPrevented: true }), full), null);
  assert.equal(escape(key('Escape', { isComposing: true }), full), null);
});

test('a held Escape does one thing only', () => {
  assert.equal(escape(key('Escape', { repeat: true }), full), null);
});

test('search text takes Escape, an empty search field does not', () => {
  const typed = key('Escape', { target: target({ type: 'search', value: 'abc' }) });
  assert.equal(escape(typed, full), null);
  const clear = key('Escape', { target: target({ type: 'search', value: '' }) });
  assert.equal(escape(clear, full), 'leave');
});

test('a field of the track editor takes Escape', () => {
  const editing = key('Escape', { target: target({ type: 'number', value: '128', editorField: true }) });
  assert.equal(escape(editing, full), 'editor');
});

test('other keys do nothing', () => {
  assert.equal(escape(key('Enter'), full), null);
});

/** Escape on the set builder screen: what the screen does with it, and then full screen. */
function press(on, more = {}) {
  const e = key('Escape', { defaultPrevented: false, ...more });
  const set = setKey(e, { searching: false, selected: false, open: false, ...on });
  if (set) e.defaultPrevented = true;
  return [set, escape(e, full)];
}

test('the search box, then the selection, and only then full screen takes Escape', () => {
  assert.deepEqual(press({ searching: true, selected: true }), ['search', null]);
  assert.deepEqual(press({ selected: true }), ['clear', null]);
  assert.deepEqual(press({}), [null, 'leave']);
  // Its own field has closed the search box already: the selection stays for the next press.
  assert.deepEqual(press({ selected: true }, { defaultPrevented: true }), [null, null]);
});

test('a held Escape or one for a menu clears no selection', () => {
  assert.deepEqual(press({ selected: true }, { repeat: true }), [null, null]);
  assert.equal(press({ selected: true, open: true })[0], null);
  const panel = { type: 'button', matches: () => false, closest: (s) => (s === '.panel' ? {} : null) };
  assert.equal(press({ selected: true }, { target: panel })[0], null);
});

test('Delete removes the selected tracks, but not while a field is written in', () => {
  const on = { searching: false, selected: true, open: false };
  assert.equal(setKey(key('Delete'), on), 'remove');
  assert.equal(setKey(key('Delete'), { ...on, selected: false }), null);
  assert.equal(setKey(key('Delete'), { ...on, open: true }), null);
  for (const more of [{ defaultPrevented: true }, { repeat: true }, { shiftKey: true }, { ctrlKey: true }]) {
    assert.equal(setKey(key('Delete', more), on), null, JSON.stringify(more));
  }
  assert.equal(setKey(key('Delete', { target: { matches: (s) => s.startsWith('input') } }), on), null);
  assert.equal(setKey(key('Backspace'), on), null);
});

/** A drag of the first of two rows; the pointer is then below the second. */
function dragging(moves = true) {
  const at = (top) => Object.assign(new Node(), { getBoundingClientRect: () => ({ left: 0, right: 500, width: 500, top, bottom: top + 40 }) });
  const [handle, list] = [new Node(), at(0)];
  handle.setPointerCapture = () => {};
  const drops = [];
  const pointer = (type, x, y) => handle.dispatchEvent(Object.assign(new Event(type), { clientX: x, clientY: y }));
  drag({ button: 0, clientX: 10, clientY: 10, pointerId: 1 }, handle, {
    label: 'x', list, scroller: at(0), rows: () => [0, 44].map((top) => ({ el: at(top), top, bottom: top + 40 })), drop: (goal) => drops.push(goal),
  });
  if (moves) pointer('pointermove', 20, 300);
  const down = () => {
    const e = Object.assign(new Event('keydown', { cancelable: true }), { key: 'Escape' });
    document.dispatchEvent(e);
    return e.defaultPrevented;
  };
  /** Whether a click on the number is let through. */
  const click = () => handle.dispatchEvent(new Event('click', { cancelable: true }));
  return { drops, down, click, up: () => pointer('pointerup', 20, 300), ghosts: () => document.body.all('ghost').length };
}

test('Escape during a drag ends the drag and nothing else', () => {
  const d = dragging();
  assert.equal(d.ghosts(), 1);
  // Taken: neither the selection nor full screen hears of it.
  assert.equal(d.down(), true);
  assert.equal(d.ghosts(), 0);
  d.up();
  assert.deepEqual(d.drops, []);
  // The next one is free again.
  assert.equal(d.down(), false);
});

test('letting go long after Escape is no press of the number', async () => {
  const d = dragging();
  d.down();
  await sleep(5);
  document.dispatchEvent(new Event('pointerup'));
  assert.equal(d.click(), false);
  await sleep(5);
  assert.equal(d.click(), true);
  // Let go outside the window: the next press counts.
  const out = dragging();
  out.down();
  document.dispatchEvent(new Event('pointerdown'));
  assert.equal(out.click(), true);
});

test('a drag that is let go drops once and leaves Escape alone', () => {
  const d = dragging();
  d.up();
  assert.deepEqual(d.drops, [{ gap: 2 }]);
  assert.equal(d.down(), false);
  const press = dragging(false);
  press.up();
  assert.deepEqual(press.drops, []);
});
