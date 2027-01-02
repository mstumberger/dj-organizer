// A playlist, or the set on screen, as plain files in a new folder.

import { app, chooseFolder, dialog, job, message } from './app.js';
import { count, h } from './dom.js';
import { tickList } from './usb.js';

const LEFT = 8;
const FOLDER = 'export-to';

/** Asks how and where, then copies the tracks `ids`, in their order. `saved` is the id of the playlist
 * that holds exactly these, when one does. */
export async function exportFiles({ name, ids, saved = null }) {
  let chosen = null;
  const radio = (value, label) => h('input', { type: 'radio', name: 'kind', checked: value === 'music', 'aria-label': label, onchange: () => pick(value === 'rekordbox') });
  const music = radio('music', 'Music files only');
  const rekordbox = radio('rekordbox', 'For rekordbox');
  const numbered = h('input', { type: 'checkbox', checked: true });
  const to = h('input', { type: 'text', spellcheck: 'false', value: localStorage.getItem(FOLDER) ?? '', placeholder: 'A folder that is there' });
  const there = h('input', { type: 'text', spellcheck: 'false' });
  const more = h('label', { class: 'field' }, 'This folder on the rekordbox computer', there,
    h('span', { class: 'hint' }, 'Only when rekordbox does not find the files. For example E:\\Friday'));
  more.hidden = true;
  let forRekordbox = false;
  const pick = (on) => {
    forRekordbox = on;
    more.hidden = !on;
  };
  const wrong = h('p', { class: 'warn', role: 'alert' });
  const close = () => form.closest('dialog').close();
  const choose = async () => {
    const path = await chooseFolder('Export into which folder?', to.value || '/mnt');
    if (path) to.value = path;
  };
  const stick = () => {
    tickList(saved);
    close();
    app.go('usb');
  };
  const form = h('form', { onsubmit: (e) => {
    e.preventDefault();
    if (!to.value.trim()) {
      wrong.textContent = 'Choose a folder first.';
      return;
    }
    localStorage.setItem(FOLDER, to.value.trim());
    chosen = {
      ids,
      name,
      to: to.value.trim(),
      rekordbox: forRekordbox,
      numbered: numbered.checked,
      there: forRekordbox ? there.value.trim() || null : null,
    };
    close();
  } },
  h('p', {}, h('label', { class: 'check' }, music, 'Music files only'), h('br'),
    h('span', { class: 'hint' }, 'The tracks, copied into a new folder.')),
  h('p', {}, h('label', { class: 'check' }, rekordbox, 'For rekordbox'), h('br'),
    h('span', { class: 'hint' }, 'The same, with a playlist file. Without the BPM, grid, key and cues of this app: rekordbox analyses the tracks itself.')),
  saved === null ? null : h('p', { class: 'row' },
    h('span', { class: 'hint grow' }, 'A USB stick for CDJs is written in USB sticks, with the analysis of this app.'),
    h('button', { type: 'button', onclick: stick }, 'Go to USB sticks')),
  h('label', { class: 'check' }, numbered, 'Number the files in playlist order'),
  h('div', { class: 'row' },
    h('label', { class: 'field grow' }, 'Folder', to),
    h('button', { type: 'button', onclick: choose }, 'Choose...')),
  h('p', { class: 'hint' }, 'Take one outside the folders you scan. Else the next scan finds the copies as duplicates.'),
  more, wrong,
  h('div', { class: 'row end' }, h('button', { type: 'submit', class: 'primary' }, 'Export')));
  const closed = dialog(`Export ${name}`, form, [{ label: 'Cancel', value: null }]);
  music.focus();
  await closed;
  if (!chosen) return;
  const done = await job('Exporting', 'export_files', chosen, { cancel: true, kind: 'files' });
  if (!done) return;
  message(after(done), 'note');
}

function after(done) {
  if (done.cancelled) return 'Export stopped. Nothing of it was left in the folder.';
  const more = done.left.length - LEFT;
  return [
    `${count(done.files, 'file')} in ${done.folder}`,
    ...done.warnings,
    ...(done.left.length ? [`${count(done.left.length, 'track')} left out:`] : []),
    ...done.left.slice(0, LEFT).map((l) => `${l.name}: ${l.why}`),
    ...(more > 0 ? [`and ${more} more`] : []),
    ...(done.list ? [`In rekordbox: turn on Auto Analysis, then File > Import > Import Playlist, and choose ${done.list.split(/[\\/]/).at(-1)}.`] : []),
  ].join('\n');
}
