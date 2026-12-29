import { app, ask, chooseFolder, chooseHome, confirm, job, message, trackName } from './app.js';
import { count, empty, h, keyChip, minutes } from './dom.js';
import { deckButtons, mixButtons, mixFrom } from './decks.js';
import { openInSets } from './sets.js';

const view = { selected: null };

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
      open(detail);
    },
  }, h('span', {}, l.name), h('span', { class: 'dim' }, String(l.tracks))))));
  drawSide();
  box.append(h('div', { class: 'split playlists-split' }, side, detail));
  await open(detail);
}

async function open(detail, focus) {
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
    if (done) await open(detail, { at: to, direction });
  };
  const there = list.tracks.filter((t) => !t.gone);
  const ids = there.map((t) => t.id);
  const rows = list.tracks.map((t, i) => {
    const up = h('button', { type: 'button', class: 'plain', disabled: i === 0, onclick: () => move(i, i - 1, 'up'), 'aria-label': `Move up: ${t.gone ? i + 1 : trackName(t)}` }, 'Up');
    const down = h('button', { type: 'button', class: 'plain', disabled: i === list.tracks.length - 1, onclick: () => move(i, i + 1, 'down'), 'aria-label': `Move down: ${t.gone ? i + 1 : trackName(t)}` }, 'Down');
    return h('tr', {},
      h('td', { class: 'num dim' }, String(i + 1)),
      h('td', {}, t.gone ? h('span', { class: 'warn' }, 'This file is not there any more') : trackName(t)),
      h('td', { class: 'num' }, t.bpm?.toFixed(1) ?? '-'),
      h('td', {}, keyChip(t.key, t.key_source, t.guess)),
      h('td', { class: 'num' }, minutes(t.seconds)),
      h('td', { class: 'row tight' }, up, down),
      h('td', { class: 'row tight' }, t.gone ? null : [deckButtons(t), mixFrom(ids, there.indexOf(t), trackName(t))]));
  });
  detail.replaceChildren(
    h('form', { class: 'row', onsubmit: rename },
      h('label', { class: 'grow' }, h('span', { class: 'sr' }, 'Playlist name'), name),
      h('button', { type: 'submit' }, 'Rename'),
      h('span', { class: 'dim' }, count(list.tracks.length, 'track')),
      h('button', { type: 'button', disabled: !ids.length, title: 'Look at its steps and change its tracks. The playlist stays as it is until you save over it.', onclick: () => openInSets(list.id) }, 'Open in set builder'),
      mixButtons(ids)),
    h('table', { class: 'tracks' },
      h('thead', {}, h('tr', {}, ['#', 'Track', 'BPM', 'Key', 'Length', 'Order', 'Preview'].map((t) => h('th', {}, t)))),
      h('tbody', {}, rows)));
  if (focus) {
    const buttons = rows[focus.at].querySelectorAll('button');
    const wanted = buttons[focus.direction === 'up' ? 0 : 1];
    (wanted.disabled ? buttons[focus.direction === 'up' ? 1 : 0] : wanted).focus();
  }
}
