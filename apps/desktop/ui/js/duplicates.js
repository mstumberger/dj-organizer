import { app, ask, chooseFolder, chooseHome, confirm, confirmTyped, job, message } from './app.js';
import { count, empty, gigabytes, h, minutes } from './dom.js';

const PAGE = 40;
// The last look, kept when the user goes to another screen and back.
const view = { found: null, plan: null, confirmed: new Set(), listen: false, folders: [], home: null };

export async function duplicates(box) {
  if (!app.state.home_exists) {
    box.append(empty('Choose the master folder first', 'Copies are moved aside into the master folder.',
      h('button', { type: 'button', class: 'primary', onclick: chooseHome }, 'Choose master folder')));
    return;
  }
  if (view.home !== app.state.home) Object.assign(view, { found: null, plan: null, home: app.state.home, confirmed: new Set() });
  if (!app.state.tracks) {
    box.append(empty('Nothing to compare yet', 'Scan your music in the Library first.',
      h('button', { type: 'button', class: 'primary', onclick: () => app.go('library') }, 'Go to Library')));
    return;
  }
  const redraw = () => {
    // A job can end after the user left this screen and came back.
    if (!box.isConnected) {
      app.refresh(true);
      return;
    }
    const top = box.scrollTop;
    box.replaceChildren();
    draw(box, redraw).then(() => {
      box.scrollTop = top;
    });
  };
  await draw(box, redraw);
}

async function draw(box, redraw) {
  const listen = h('input', { type: 'checkbox', checked: view.listen, onchange: () => (view.listen = listen.checked) });
  const find = async () => {
    const found = await job('Looking for copies', 'duplicates', { listen: view.listen }, { cancel: true });
    if (!found || found.cancelled) return;
    view.found = found;
    view.plan = null;
    view.confirmed.clear();
    redraw();
  };
  box.append(
    h('h1', {}, 'Duplicates'),
    h('div', { class: 'row toolbar' },
      h('button', { type: 'button', class: view.found ? '' : 'primary', onclick: find }, 'Find copies'),
      h('label', { class: 'check' }, listen, 'Also compare how tracks sound (slow the first time)'),
      h('span', { class: 'hint' }, 'Looking changes nothing.')));

  if (view.found) results(box, redraw);
  else box.append(h('p', { class: 'dim' }, 'Press Find copies to see which tracks you have more than once.'));
  await runList(box, redraw);
}

function results(box, redraw) {
  const { exact, similar, names, names_total: namesTotal, exact_bytes: bytes, failed, stale } = view.found;
  if (stale) box.append(h('p', { class: 'warn' }, `${count(stale, 'file')} changed or gone since the last scan. Scan again.`));
  if (failed.length) box.append(details(`${count(failed.length, 'file')} could not be read`, failed.map((f) => `${f.file}: ${f.why}`)));

  box.append(
    h('h2', {}, `Certain copies: ${count(exact.length, 'group')}, ${gigabytes(bytes)} to free`),
    h('p', { class: 'dim' }, 'The same file, or the same audio with other tags. One of each is kept.'),
    exact.length ? paged(exact, (g) => group(g)) : h('p', {}, 'None found.'),
    h('h2', {}, `Same recording, encoded differently: ${count(similar.length, 'group')}`),
    h('p', { class: 'dim' }, 'Nothing happens to these unless you tick them, one by one.'),
    similar.length
      ? paged(similar, (g) => group(g, redraw))
      : h('p', {}, view.listen ? 'None found.' : 'Tick "Also compare how tracks sound" and find copies again to look for these.'),
    details(`Only the name is the same: ${count(namesTotal, 'group')} (a hint, never moved)`, names.map((n) => n.join('  |  '))),
    plan(redraw));
}

function details(title, lines) {
  return h('details', {}, h('summary', {}, title), h('ul', { class: 'paths' }, lines.map((l) => h('li', {}, l))));
}

function paged(items, render) {
  const list = h('div', {});
  let shown = 0;
  const more = h('button', { type: 'button', onclick: () => next() });
  const next = () => {
    list.append(...items.slice(shown, shown + PAGE).map(render));
    shown = Math.min(items.length, shown + PAGE);
    more.hidden = shown >= items.length;
    more.textContent = `Show more (${items.length - shown} left)`;
  };
  next();
  return h('div', {}, list, more);
}

function group(g, redraw) {
  const tick = redraw && h('input', {
    type: 'checkbox',
    checked: view.confirmed.has(g.id),
    onchange: (e) => {
      if (e.target.checked) view.confirmed.add(g.id);
      else view.confirmed.delete(g.id);
      // The summary no longer says what would happen.
      view.plan = null;
      redraw();
    },
  });
  return h('article', { class: 'group' },
    h('header', {},
      tick ? h('label', { class: 'check' }, tick, 'These are the same track, move the extra copies') : null,
      h('span', {}, `Kept because ${g.why}.`)),
    h('table', {}, h('tbody', {}, g.files.map((f) => h('tr', { class: f.keep ? 'keep' : '' },
      h('td', {}, f.keep ? h('span', { class: 'badge' }, 'keep') : h('span', { class: 'dim' }, 'copy')),
      h('td', { class: 'path' }, f.path),
      h('td', {}, [f.artist, f.title].filter(Boolean).join(' - ')),
      h('td', { class: 'num' }, minutes(f.seconds)),
      h('td', { class: 'num' }, `${f.codec ?? '?'} ${f.kbps} kbit/s`),
      h('td', { class: 'num' }, `${(f.bytes / 1e6).toFixed(1)} MB`))))));
}

function plan(redraw) {
  const make = async () => {
    const made = await job('Making the summary', 'plan', { confirmed: [...view.confirmed], folders: view.folders }, { cancel: true });
    if (!made || made.cancelled) return;
    view.plan = made;
    redraw();
  };
  const limit = async () => {
    const path = await chooseFolder('Only move files below this folder', view.folders[0] ?? '/mnt');
    if (!path) return;
    view.folders = [path];
    view.plan = null;
    redraw();
  };
  const box = h('section', { class: 'plan' },
    h('h2', {}, 'Tidy up'),
    h('p', {}, 'Every track goes into the Tracks folder once. Extra copies go to a quarantine folder, where they stay until you delete them. Every move can be undone.'),
    h('div', { class: 'row' },
      h('button', { type: 'button', onclick: make, class: 'primary' }, 'Show what would happen'),
      h('button', { type: 'button', onclick: limit }, 'Only one folder...'),
      view.folders.length ? h('span', {}, view.folders[0], ' ', h('button', {
        type: 'button',
        class: 'plain',
        onclick: () => {
          view.folders = [];
          view.plan = null;
          redraw();
        },
      }, 'All folders')) : h('span', { class: 'dim' }, 'All scanned folders')));
  const p = view.plan;
  if (!p) return box;
  const bytes = gigabytes(p.copy_bytes);
  let without = false;
  const apply = async () => {
    const yes = await confirm(`Move ${count(p.total, 'file')}?`, [
      `${count(p.into_tracks, 'file')} move into Tracks.`,
      `${count(p.copies, 'extra copy', 'extra copies')} (${bytes}) move to quarantine. Nothing is deleted.`,
      'Other programs that point to the old places, rekordbox too, will not find these files there any more.',
    ], 'Move the files');
    if (!yes) return;
    const done = await job('Moving files', 'apply', { token: p.token, without_playlists: without });
    if (!done) return;
    view.plan = null;
    view.found = null;
    report(`Run ${done.run}: ${count(done.moved, 'file')} moved.`, done);
    await app.refresh(true);
  };
  const button = h('button', { type: 'button', class: 'primary', onclick: apply, disabled: !p.total || p.not_imported.length > 0 }, 'Move the files...');
  box.append(h('div', { class: 'summary' },
    h('dl', {},
      h('dt', {}, 'Into Tracks'), h('dd', {}, String(p.into_tracks)),
      h('dt', {}, 'Copies to quarantine'), h('dd', {}, String(p.copies)),
      h('dt', {}, 'Space held by copies'), h('dd', {}, bytes)),
    p.stale ? h('p', { class: 'warn' }, `${count(p.stale, 'file')} changed since the last scan and are left out. Scan again.`) : null,
    p.loose_files ? h('p', { class: 'dim' }, `${count(p.loose_files, 'file')} in ${count(p.loose_folders, 'folder')} without copies are not in a playlist, so their order is not recorded.`) : null,
    details(`Every move${p.total > p.moves.length ? ` (first ${p.moves.length} of ${p.total})` : ''}`,
      p.moves.map((m) => (m.to ? `${m.from}  ->  ${m.to}` : `copy, to quarantine: ${m.from}`))),
    p.not_imported.length ? h('div', { class: 'warnbox' },
      h('p', {}, 'These folders hold copies and are not playlists yet. Import them first, so their track lists survive the move.'),
      h('ul', { class: 'paths' }, p.not_imported.slice(0, 50).map((d) => h('li', {}, d))),
      h('div', { class: 'row' },
        h('button', {
          type: 'button',
          onclick: async () => {
            const done = await job('Importing playlists', 'import_playlists', { folders: p.not_imported });
            if (!done) return;
            message([`${count(done.lists.length, 'playlist')} imported.`, ...done.warnings.slice(0, 8)].join('\n'), 'note');
            await make();
          },
        }, 'Import these as playlists'),
        h('label', { class: 'check' }, h('input', {
          type: 'checkbox',
          onchange: (e) => {
            without = e.target.checked;
            button.disabled = !without;
          },
        }), 'Go on without playlists for them'))) : null,
    h('div', { class: 'row' }, button)));
  return box;
}

function report(title, done) {
  const lines = [title];
  if (done.skipped_total) {
    lines.push(`${count(done.skipped_total, 'file')} stayed where they were:`, ...done.skipped.slice(0, 8).map((s) => `${s.file}: ${s.why}`));
  }
  lines.push(...done.problems.slice(0, 8));
  message(lines.join('\n'), 'note');
}

async function runList(box, redraw) {
  const runs = await ask('runs', {});
  if (!runs?.length) return;
  const after = async (title, done) => {
    view.plan = null;
    view.found = null;
    report(title, done);
    await app.refresh(true);
  };
  const undo = async (run) => {
    const changed = h('input', { type: 'checkbox' });
    const yes = await confirm(`Undo run ${run.id}?`, [`${count(run.moved, 'file')} move back to where they were.`], 'Move them back', {
      extra: h('label', { class: 'check' }, changed, 'Also move back files that were changed since'),
    });
    if (!yes) return;
    const done = await job('Moving files back', 'undo', { run: run.id, changed: changed.checked });
    if (done) await after(`Run ${run.id}: ${count(done.moved, 'file')} are back.`, done);
  };
  const purge = async (run) => {
    const typed = await confirmTyped(`Delete the copies of run ${run.id} for good?`, [
      `${count(run.quarantined, 'copy', 'copies')} (${gigabytes(run.bytes)}) are deleted. They cannot be brought back.`,
      `After that, run ${run.id} cannot be undone.`,
    ], String(run.id), 'Delete for good');
    if (typed === null) return;
    const done = await job('Deleting copies', 'purge', { run: run.id, typed });
    if (done) await after(`${count(done.moved, 'copy', 'copies')} deleted.`, done);
  };
  box.append(h('section', {},
    h('h2', {}, 'Earlier runs'),
    h('table', { class: 'runs' },
      h('thead', {}, h('tr', {}, ['Run', 'When', 'State', 'Files moved', 'Copies held', ''].map((t) => h('th', {}, t)))),
      h('tbody', {}, runs.map((run) => h('tr', {},
        h('td', { class: 'num' }, String(run.id)),
        h('td', {}, run.started),
        h('td', {}, { applied: 'done', undone: 'undone', purged: 'copies deleted' }[run.state] ?? run.state),
        h('td', { class: 'num' }, String(run.moved)),
        h('td', { class: 'num' }, `${run.quarantined} (${gigabytes(run.bytes)})`),
        h('td', { class: 'row tight' },
          run.state === 'applied' ? h('button', { type: 'button', onclick: () => undo(run) }, 'Undo...') : null,
          run.quarantined && run.state === 'applied' ? h('button', { type: 'button', class: 'danger', onclick: () => purge(run) }, 'Delete copies...') : null)))))));
}
