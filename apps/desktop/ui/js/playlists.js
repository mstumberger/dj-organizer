import { app, ask, call, chooseFolder, chooseHome, confirm, dialog, job, message, trackName } from './app.js';
import { count, empty, h, keyChip, minutes } from './dom.js';
import { deckButtons, mixButtons, mixFrom } from './decks.js';
import { exportFiles } from './exportfiles.js';
import { notInSet, openAround, openInSets } from './sets.js';

const view = { selected: null };
/** The list the Playlists screen shows when it opens. */
export const showList = (id) => (view.selected = id);
/** A set holds them all, so more than this is asked about first. */
const MANY = 30;

const added = ({ name, added: n, already }) => {
  if (!already) return `${count(n, 'track')} added to ${name}.`;
  if (!n) return already === 1 ? `It is already in ${name}.` : `All ${already} were already in ${name}.`;
  return `${n} added to ${name}, ${already} ${already === 1 ? 'was' : 'were'} already in it.`;
};

/** Puts the tracks `ids` into a playlist that is chosen or named here. */
export async function addToPlaylist(ids) {
  const lists = await ask('playlists', {});
  if (!lists) return;
  const wrong = h('p', { class: 'warn', role: 'alert' });
  let busy = false;
  const send = async (target) => {
    if (busy) return;
    busy = true;
    wrong.textContent = '';
    try {
      const done = await call('add_to_playlist', { ...target, ids });
      form.closest('dialog').close();
      showList(done.id);
      message([added(done), ...done.warnings.slice(0, 8)].join('\n'), 'note');
      await app.refresh();
    } catch (error) {
      wrong.textContent = String(error);
    }
    busy = false;
  };
  const name = h('input', { type: 'text', maxlength: '120', required: true, placeholder: 'Name', 'aria-label': 'Name of the new playlist' });
  const form = h('form', { class: 'row', onsubmit: (e) => {
    e.preventDefault();
    send({ name: name.value });
  } }, h('label', { class: 'grow' }, name), h('button', { type: 'submit' }, 'Make new playlist'));
  const choices = h('ul', { class: 'lists choose', 'aria-label': 'Playlists' });
  const draw = (words) => choices.replaceChildren(...lists
    .filter((l) => l.name.toLowerCase().includes(words.trim().toLowerCase()))
    .map((l) => h('li', {}, h('button', { type: 'button', onclick: () => send({ id: l.id }) },
      h('span', {}, l.name), h('span', { class: 'dim' }, count(l.tracks, 'track'))))));
  draw('');
  const filter = lists.length > 8
    ? h('input', { type: 'search', spellcheck: 'false', placeholder: 'Find a playlist', 'aria-label': 'Find a playlist', oninput: () => draw(filter.value) })
    : null;
  const closed = dialog(`Add ${count(ids.length, 'track')} to a playlist`,
    h('div', {}, filter, lists.length ? choices : null, h('p', { class: 'label' }, lists.length ? 'Or a new one' : 'A new one'), form, wrong),
    [{ label: 'Cancel', value: null }]);
  (filter ?? choices.firstChild?.firstChild ?? name).focus();
  await closed;
}

export async function playlists(box) {
  if (!app.state.home_exists) {
    box.append(empty('Choose the master folder first', 'Playlists are kept in the master folder.',
      h('button', { type: 'button', class: 'primary', onclick: chooseHome }, 'Choose master folder')));
    return;
  }
  const lists = await ask('playlists', {});
  if (!lists) return;
  const importFolder = async () => {
    const path = await chooseFolder('Import playlists from a folder', '/mnt', 'Continue');
    if (!path) return;
    const yes = await confirm('Import playlists?', [
      `Every folder with music below ${path} becomes a playlist.`,
      'The music files stay where they are. List files are written to the Playlists folder of the master folder.',
    ], 'Import');
    if (!yes) return;
    const done = await job('Importing playlists', 'import_playlists', { folders: [path] });
    if (!done) return;
    message([`${count(done.lists.length, 'playlist')} imported.`, ...done.warnings.slice(0, 8)].join('\n'), 'note');
    await app.refresh(true);
  };
  box.append(h('h1', {}, 'Playlists'),
    h('div', { class: 'row toolbar' },
      h('button', { type: 'button', onclick: importFolder }, 'Import folder as playlists...'),
      h('span', { class: 'hint' }, 'A playlist is a list. A track in ten playlists exists once.')));
  if (!lists.length) {
    box.append(empty('No playlists yet',
      'Scan a folder in the Library, then import it here: each folder with music becomes a playlist. The set builder can save playlists too.'));
    return;
  }
  if (!lists.some((l) => l.id === view.selected)) view.selected = lists[0].id;

  const detail = h('div', { class: 'detail' });
  const side = h('ul', { class: 'lists', 'aria-label': 'Playlists' });
  const drawSide = () => side.replaceChildren(...lists.map((l) => h('li', {}, h('button', {
    type: 'button',
    'aria-current': l.id === view.selected ? 'true' : null,
    onclick: () => {
      view.selected = l.id;
      drawSide();
      open(detail, null, removed);
    },
  }, h('span', {}, l.name), h('span', { class: 'dim' }, String(l.tracks))))));
  drawSide();
  box.append(h('div', { class: 'split playlists-split' }, side, detail));
  const removed = () => {
    lists.find((l) => l.id === view.selected).tracks--;
    drawSide();
  };
  await open(detail, null, removed);
}

async function open(detail, focus, removed) {
  const list = await ask('playlist', { id: view.selected });
  if (!list) return;
  const name = h('input', { type: 'text', value: list.name, maxlength: '120' });
  const rename = async (e) => {
    e.preventDefault();
    if (name.value === list.name) return;
    const done = await ask('rename_playlist', { id: list.id, name: name.value });
    if (!done) return;
    if (done.warnings.length) message(done.warnings.slice(0, 8).join('\n'), 'note');
    await app.refresh(true);
  };
  const move = async (from, to, direction) => {
    if (to < 0 || to >= list.tracks.length) return;
    const done = await ask('move_track', { id: list.id, from, to, track: list.tracks[from].id });
    if (done) await open(detail, { at: to, direction }, removed);
  };
  const remove = async (at) => {
    const done = await ask('remove_from_playlist', { id: list.id, at, track: list.tracks[at].id });
    if (!done) return open(detail, null, removed);
    if (done.warnings.length) message(done.warnings.slice(0, 8).join('\n'), 'note');
    removed();
    await open(detail, { at: Math.min(at, list.tracks.length - 2), direction: 'remove' }, removed);
  };
  const around = async () => {
    const chosen = [...new Set(ids)];
    if (chosen.length > MANY && !(await confirm('Build a set around all of them?', [
      `${list.name} has ${count(chosen.length, 'track')} here. A set must hold them all, so it gets at least that long.`,
    ], 'Use them all'))) return;
    openAround(await notInSet(chosen, []));
  };
  const there = list.tracks.filter((t) => !t.gone);
  const ids = there.map((t) => t.id);
  const rows = list.tracks.map((t, i) => {
    const up = h('button', { type: 'button', class: 'plain', disabled: i === 0, onclick: () => move(i, i - 1, 'up'), 'aria-label': `Move up: ${t.gone ? i + 1 : trackName(t)}` }, 'Up');
    const down = h('button', { type: 'button', class: 'plain', disabled: i === list.tracks.length - 1, onclick: () => move(i, i + 1, 'down'), 'aria-label': `Move down: ${t.gone ? i + 1 : trackName(t)}` }, 'Down');
    const out = h('button', { type: 'button', class: 'plain', title: 'Out of this playlist only. The file and the library stay.', onclick: () => remove(i), 'aria-label': `Remove from this playlist: ${t.gone ? i + 1 : trackName(t)}` }, 'Remove');
    return h('tr', {},
      h('td', { class: 'num dim' }, String(i + 1)),
      h('td', {}, t.gone ? h('span', { class: 'warn' }, 'This file is not there any more') : trackName(t)),
      h('td', { class: 'num' }, t.bpm?.toFixed(1) ?? '-'),
      h('td', {}, keyChip(t.key, t.key_source, t.guess)),
      h('td', { class: 'num' }, minutes(t.seconds)),
      h('td', { class: 'row tight' }, up, down, out),
      h('td', { class: 'row tight' }, t.gone ? null : [deckButtons(t), mixFrom(ids, there.indexOf(t), trackName(t))]));
  });
  detail.replaceChildren(
    h('form', { class: 'row', onsubmit: rename },
      h('label', { class: 'grow' }, h('span', { class: 'sr' }, 'Playlist name'), name),
      h('button', { type: 'submit' }, 'Rename'),
      h('span', { class: 'dim' }, count(list.tracks.length, 'track')),
      h('button', { type: 'button', disabled: !ids.length, title: 'Look at its steps and change its tracks. The playlist stays as it is until you save over it.', onclick: () => openInSets(list.id) }, 'Open in set builder'),
      h('button', { type: 'button', disabled: !ids.length, title: 'Opens the set builder: every set built there holds all of these tracks, with others around them', onclick: around }, 'Build a set around these'),
      h('button', { type: 'button', disabled: !list.tracks.length, title: 'As music files, or as a folder for rekordbox', onclick: () => exportFiles({ name: list.name, ids: list.tracks.map((t) => t.id), saved: list.id }) }, 'Export...'),
      mixButtons(ids)),
    h('table', { class: 'tracks' },
      h('thead', {}, h('tr', {}, ['#', 'Track', 'BPM', 'Key', 'Length', 'Order', 'Preview'].map((t) => h('th', {}, t)))),
      h('tbody', {}, rows)));
  if (focus?.direction === 'remove') {
    (rows[focus.at]?.querySelectorAll('button')[2] ?? name).focus();
  } else if (focus) {
    const buttons = rows[focus.at].querySelectorAll('button');
    const wanted = buttons[focus.direction === 'up' ? 0 : 1];
    (wanted.disabled ? buttons[focus.direction === 'up' ? 1 : 0] : wanted).focus();
  }
}
