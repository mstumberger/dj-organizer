import { app, ask, confirm, job, message } from './app.js';
import { count, gigabytes, h } from './dom.js';

const view = { playlists: new Set() };

/** Ticks a list to be written on a stick. */
export const tickList = (id) => view.playlists.add(id);

export async function usb(box) {
  const content = h('div', {});
  const look = async () => {
    const [found, lists] = [await ask('usb_drives', {}), app.state.home_exists ? await ask('playlists', {}) : []];
    if (found) draw(content, found, lists ?? [], look);
  };
  box.append(h('h1', {}, 'USB sticks'),
    h('div', { class: 'row toolbar' },
      h('button', { type: 'button', onclick: look }, 'Look for drives again'),
      h('span', { class: 'hint' }, 'Only USB drives are shown. Looking changes nothing.')),
    content);
  await look();
}

function draw(content, { token, drives }, lists, look) {
  if (!drives.length) {
    content.replaceChildren(h('div', { class: 'empty' },
      h('h2', {}, 'No USB drive found'),
      h('p', {}, 'Plug in a stick, open it in your file manager, then look again.')));
    return;
  }
  content.replaceChildren(exportBox(drives, lists, look), h('h2', {}, 'Drives'), ...drives.map((d) => drive(d, token, look)));
}

function exportBox(drives, lists, look) {
  const places = drives.flatMap((d) => d.volumes.flatMap((v) => v.mounts.filter((m) => m.stick && m.path).map((m) => ({ ...m, label: v.label }))));
  const box = h('section', { class: 'card' }, h('h2', {}, 'Put playlists on a stick'));
  // What the program leaves to the system is said there.
  const elsewhere = drives.some((d) => d.missing);
  if (!places.length) {
    box.append(h('p', {}, `No open FAT32 stick. Plug one in and open it in your file manager${elsewhere ? '' : ', or format one below'}.`));
    return box;
  }
  if (!lists.length) {
    box.append(h('p', {}, 'No playlists yet. Make one in Playlists or in the Set builder.'));
    return box;
  }
  const to = h('select', {}, places.map((p) => h('option', { value: p.path }, `${p.label || 'Unnamed'} (${p.shown})`)));
  const choose = h('fieldset', {}, h('legend', {}, 'Playlists'),
    lists.map((l) => h('label', { class: 'check' }, h('input', {
      type: 'checkbox',
      checked: view.playlists.has(l.id),
      onchange: (e) => (e.target.checked ? view.playlists.add(l.id) : view.playlists.delete(l.id)),
    }), `${l.name} (${l.tracks})`)));
  const run = async () => {
    const ids = lists.map((l) => l.id).filter((id) => view.playlists.has(id));
    if (!ids.length) {
      message('Tick at least one playlist.');
      return;
    }
    const yes = await confirm('Write to the stick?', [
      `${count(ids.length, 'playlist')} and their tracks are copied to ${to.value}.`,
      'The stick\'s databases are rewritten; a copy of the old ones is kept in the master folder. Other playlists on the stick stay, and so do cues that were set on a player.',
      'This takes a while. Do not unplug the stick.',
    ], 'Write the stick');
    if (!yes) return;
    const done = await job('Writing the stick', 'export', { playlists: ids, mount: to.value });
    if (!done) return;
    message([
      `${count(done.playlists, 'playlist')} with ${count(done.tracks, 'track')} are on the stick and checked. ${elsewhere ? 'Use "Safely Remove Hardware" of Windows' : 'Press Eject'} before you unplug it.`,
      ...(done.backup ? [`The old databases are in ${done.backup}`] : []),
      ...done.notes.slice(0, 8),
    ].join('\n'), 'note');
    look();
  };
  box.append(choose, h('p', { class: 'dim' }, 'Cues go along on their pads A to H. A cue has no length on the stick: loops stay in this app.'), h('div', { class: 'row' },
    h('label', { class: 'check' }, 'Stick', to),
    h('button', { type: 'button', class: 'primary', onclick: run }, 'Export...')));
  return box;
}

function drive(d, token, look) {
  const contents = d.volumes.map((v) => h('tr', {},
    h('td', {}, v.device),
    h('td', {}, v.label || '-'),
    h('td', {}, v.kind || '?'),
    h('td', { class: 'num' }, gigabytes(v.bytes)),
    h('td', { class: 'num' }, v.used === null ? 'unknown' : gigabytes(v.used)),
    h('td', {}, v.mounts.length
      ? v.mounts.map((m) => h('div', {}, m.shown, m.rekordbox ? h('span', { class: 'mark' }, 'holds a rekordbox export') : null))
      : h('span', { class: 'dim' }, 'not open'))));
  return h('section', { class: 'card' },
    h('h3', {}, `${d.vendor} ${d.model}`.trim() || 'USB drive', ` (${d.name})`),
    h('p', { class: 'dim' }, `Serial ${d.serial || 'none'}, ${gigabytes(d.bytes)}`),
    contents.length
      ? h('table', {}, h('thead', {}, h('tr', {}, ['Device', 'Name', 'Kind', 'Size', 'Used', 'Open at'].map((t) => h('th', {}, t)))), h('tbody', {}, contents))
      : h('p', {}, 'No content found.'),
    d.missing ? missing('Eject', d.missing.eject) : ejectRow(d, token, look),
    d.missing ? missing('Format this stick for CDJs', d.missing.format) : d.refused ? h('p', { class: 'warn' }, `Never formatted: ${d.refused.replace(/^this drive is refused: /, '')}.`) : formatForm(d, token, look));
}

/** A button this system has no use for yet, and what to do instead. */
function missing(label, instead) {
  return h('div', { class: 'row' }, h('button', { type: 'button', disabled: true }, label), h('span', { class: 'dim' }, `${instead}.`));
}

function ejectRow(d, token, look) {
  if (d.no_eject) return h('p', { class: 'dim' }, `Cannot be ejected here: ${d.no_eject.replace(/^this drive is refused: /, '')}.`);
  const label = d.volumes.map((v) => v.label).find(Boolean);
  const eject = async () => {
    // An old "do not unplug" must not stay beside the new answer.
    if (!app.busy) for (const m of document.querySelectorAll('.message:not(.keep)')) m.remove();
    const done = await job('Ejecting', 'eject', { token, device: d.device });
    if (done) message(`${label ? `${label} (${d.name})` : d.name}: ${done.message}`, 'note');
    look();
  };
  return h('div', { class: 'row' }, h('button', { type: 'button', onclick: eject }, 'Eject'));
}

function formatForm(d, token, look) {
  const label = h('input', { type: 'text', value: 'DJORGANIZER', maxlength: '11' });
  const typed = h('input', { type: 'text', autocomplete: 'off', spellcheck: 'false' });
  const box = h('input', { type: 'checkbox' });
  const button = h('button', { type: 'submit', class: 'danger', disabled: true }, 'Erase and format');
  // Only a help for the eyes; Rust decides again.
  const ready = () => {
    button.disabled = typed.value.trim() !== d.name || (d.precious !== null && !box.checked);
  };
  typed.addEventListener('input', ready);
  box.addEventListener('change', ready);
  const submit = async (e) => {
    e.preventDefault();
    if (button.disabled) return;
    const done = await job('Formatting', 'format', { token, device: d.device, typed: typed.value, label: label.value, erase_export: box.checked });
    if (done) message(`Done and checked: ${done.label}, ${gigabytes(done.bytes)}, ${done.cluster / 1024} KB clusters, open at ${done.mount}.`, 'note');
    look();
  };
  return h('details', {}, h('summary', {}, 'Format this stick for CDJs...'),
    h('form', { class: 'format', onsubmit: submit },
      h('p', { class: 'warn' }, `Everything on ${d.name} (${`${d.vendor} ${d.model}`.trim()}, serial ${d.serial}, ${gigabytes(d.bytes)}) will be erased and cannot be brought back.`),
      d.needs_password ? h('p', {}, 'For sticks up to 32 GB the system asks for your password.') : null,
      h('label', { class: 'field' }, 'Name of the stick, up to 11 letters and digits', label),
      d.precious ? h('label', { class: 'check warnbox' }, box, `Erase it anyway: ${d.precious}.`) : null,
      h('label', { class: 'field' }, `Type ${d.name} to erase it`, typed),
      h('div', { class: 'row' }, button)));
}
