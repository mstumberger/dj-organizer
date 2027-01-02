import { app, call, chooseHome, message } from './app.js';
import { h } from './dom.js';
import './decks.js';
import './fullscreen.js';
import { library } from './library.js';
import { duplicates } from './duplicates.js';
import { playlists } from './playlists.js';
import { sets } from './sets.js';
import { startUpdates } from './updates.js';
import { usb } from './usb.js';

const screens = [
  ['library', 'Library', library],
  ['duplicates', 'Duplicates', duplicates],
  ['playlists', 'Playlists', playlists],
  ['sets', 'Set builder', sets],
  ['usb', 'USB sticks', usb],
];
let current = 0;

const view = document.getElementById('view');
const tabs = document.getElementById('tabs');
const home = document.getElementById('home');

function draw() {
  tabs.replaceChildren(...screens.map(([, label], i) =>
    h('li', {}, h('button', {
      type: 'button',
      'aria-current': i === current ? 'page' : null,
      title: `Ctrl+${i + 1}`,
      onclick: () => go(i),
    }, label))));
  const state = app.state;
  home.replaceChildren(
    h('span', { class: 'dim' }, 'Master folder'),
    h('span', { class: 'path' }, state?.home ?? ''));
  if (state && !state.home_exists) home.append(h('span', { class: 'warn' }, 'Not there'));
}

async function show() {
  const screen = screens[current][2];
  const box = h('div', { class: `screen ${screens[current][0]}` });
  view.replaceChildren(box);
  await screen(box);
}

async function go(i) {
  current = i;
  // Messages belong to the screen they came from, except what an interrupted run left.
  for (const m of document.querySelectorAll('.message:not(.keep)')) m.remove();
  draw();
  await show();
  view.focus();
}

/** Reads the state again; with `redraw` also the open screen. */
app.refresh = async (redraw = false) => {
  try {
    app.state = await call('state');
  } catch (error) {
    message(String(error));
    return;
  }
  draw();
  const { notes, problem } = app.state;
  if (problem) message(problem);
  if (notes.length) {
    message(`Last time something was interrupted:\n${notes.join('\n')}`, 'note keep');
    await call('dismiss_notes');
  }
  if (redraw) await show();
};
app.go = (name) => go(screens.findIndex((s) => s[0] === name));

home.addEventListener('click', chooseHome);
document.addEventListener('keydown', (e) => {
  const i = Number(e.key) - 1;
  if (e.ctrlKey && screens[i] && !document.querySelector('dialog')) {
    e.preventDefault();
    go(i);
  }
});

await app.refresh(true);
startUpdates();
