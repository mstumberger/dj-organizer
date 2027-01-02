import { app, ask, chooseFolder, chooseHome, isRunning, job, message, trackName } from './app.js';
import { analyse, analyseDialog, listener } from './analyse.js';
import { addToPlaylist } from './playlists.js';
import { notInSet, openAround, pickedAround, useInSet } from './sets.js';
import { openMenu } from './menu.js';
import { tagDialog } from './tags.js';
import { count, empty, h, keyChip, keySource, minutes, waveform } from './dom.js';
import { deckButtons, hooks, loadDeck } from './decks.js';

const ROW = 32;
const PAGE = 200;
const KEYS = Array.from({ length: 12 }, (_, i) => [`${i + 1}A`, `${i + 1}B`]).flat();

// Kept when the user goes to another screen and back.
const view = { search: '', review: '', style: '', once: localStorage.getItem('library-once') === 'yes', sort: 'artist', descending: false, scroll: 0, folders: [] };

// The Library screen that is open, told what running jobs find.
let live = null;
const open = () => (live?.box.isConnected ? live : null);

async function scanFolders(folders) {
  const done = await job('Scanning', 'scan', { folders }, {
    cancel: true,
    kind: 'scan',
    progress: (p) => {
      if (p.step === 'Reading tags') open()?.found();
    },
  });
  await open()?.ended();
  if (!done) return;
  if (done.cancelled) {
    message('Scan stopped. What was read is kept; scan again to finish.', 'note');
    return;
  }
  message([
    `${count(done.found, 'file')} found, ${done.read} read, ${done.unchanged} unchanged, ${done.left_out} left out, ${done.broken} could not be read, ${done.missing} now missing.`,
    ...done.warnings.slice(0, 8),
  ].join('\n'), 'note');
  if (isRunning('analyze') || document.querySelector('dialog')) return;
  const choices = await ask('analysis_choices');
  if (choices?.new) await analyse(await analyseDialog());
}

listener.row = (row) => open()?.row(row);
listener.ended = () => open()?.ended();

// The master folder was just chosen.
app.scanFolder = async (path) => {
  if (!view.folders.includes(path)) view.folders.push(path);
  await app.go('library');
  await scanFolders([path]);
};

export async function library(box) {
  if (!app.state.home_exists) {
    box.append(empty('Choose the master folder first',
      `${app.state.home} is not there. The master folder is where every track will live exactly once. Connect its drive, or choose another folder.`,
      h('button', { type: 'button', class: 'primary', onclick: chooseHome }, 'Choose master folder')));
    return;
  }

  const folders = h('ul', { class: 'chips', 'aria-label': 'Folders to scan' });
  const again = h('button', { type: 'button', class: 'scans', onclick: () => scanFolders(view.folders) }, 'Scan again');
  const drawFolders = () => {
    again.hidden = !view.folders.length;
    folders.replaceChildren(...view.folders.map((path, i) =>
      h('li', {}, path, h('button', {
        type: 'button',
        class: 'plain',
        'aria-label': `Remove ${path}`,
        onclick: () => {
          view.folders.splice(i, 1);
          drawFolders();
        },
      }, 'Remove'))));
  };
  const addFolder = async () => {
    const path = await chooseFolder('Add a folder with music', view.folders.at(-1) ?? '/mnt', 'Add this folder');
    if (!path) return;
    if (!view.folders.includes(path)) view.folders.push(path);
    drawFolders();
    await scanFolders([path]);
  };

  const analyseNew = h('button', {
    type: 'button',
    disabled: !app.state.tracks,
    onclick: async () => analyse(await analyseDialog()),
  }, 'Analyse new tracks');
  const atOnce = h('input', {
    type: 'number',
    min: '1',
    max: String(app.state.most_at_once),
    value: app.state.at_once,
    title: `Fewer keep the computer free for other work, more are done sooner. From 1 to ${app.state.most_at_once}; also while an analysis runs.`,
    onchange: async () => {
      const n = Math.round(Number(atOnce.value));
      if (n >= 1) app.state.at_once = (await ask('analyse_at_once', { tracks: n })) ?? app.state.at_once;
      atOnce.value = app.state.at_once;
    },
  });
  const build = h('button', { type: 'button', class: 'primary', onclick: () => openAround() });
  const drawPicked = () => {
    const n = pickedAround();
    build.hidden = !n;
    build.textContent = `Build a set around ${count(n, 'track')}`;
  };
  drawPicked();
  const toolbar = h('div', { class: 'row toolbar' },
    h('button', { type: 'button', class: 'scans', onclick: addFolder }, 'Add folder'),
    again,
    analyseNew,
    h('label', { class: 'check' }, 'Tracks at once', atOnce),
    build,
    h('span', { class: 'hint' }, 'Scanning and analysing never change a music file.'));
  drawFolders();
  box.append(h('h1', {}, 'Library'), toolbar, folders);

  // Fetches at most once a second while a scan fills the library.
  let finding = false;
  const throttled = async (work) => {
    if (finding) return;
    finding = true;
    await work();
    setTimeout(() => (finding = false), 1000);
  };

  if (!app.state.tracks) {
    box.append(empty('No tracks yet',
      'Add a folder with music. Its tracks appear here as they are found; after that BPM, key and waveform are analysed.',
      h('button', { type: 'button', class: 'primary scans', onclick: addFolder }, 'Add folder')));
    const show = async () => {
      await app.refresh();
      if (app.state.tracks && box.isConnected) await app.refresh(true);
    };
    live = { box, found: () => throttled(show), row: () => {}, ended: show };
    return;
  }

  const shown = table(box, drawPicked);
  const freshen = async (ended) => {
    await app.refresh();
    analyseNew.disabled = !app.state.tracks;
    await shown.freshen(ended);
  };
  live = { box, found: () => throttled(() => freshen(false)), row: shown.row, ended: () => freshen(true) };
}

function table(box, drawPicked) {
  let pages = new Map();
  let total = 0;
  let generation = 0;
  // The row with the cursor, and all chosen rows by id.
  let cursor = -1;
  let cursorId = null;
  /** The row of the cursor, also when it is scrolled out of what is loaded. */
  let chosen = null;
  let anchor = -1;
  let picked = new Set();
  let dirty = false;
  let redraw = null;
  const drawn = new WeakMap();

  const search = h('input', { type: 'search', value: view.search, placeholder: 'Artist, title, folder or key', spellcheck: 'false' });
  const anything = h('option', { value: 'any' });
  const review = h('select', {}, h('option', { value: '' }, 'All tracks'), anything,
    [['key', 'Key to check'], ['grid', 'Beatgrid to check'], ['bpm', 'BPM to check']]
      .map(([value, label]) => h('option', { value }, label)));
  review.value = view.review;
  const style = h('select', { title: 'Energy ranks the tracks of the chosen style from 1 to 10. Without a choice every track is ranked in its own style.' });
  const once = h('input', { type: 'checkbox', checked: view.once, onchange: async () => {
    view.once = once.checked;
    localStorage.setItem('library-once', view.once ? 'yes' : 'no');
    reload();
    if (!view.once) return;
    // The first time every file that may be a copy is looked into; what is known is hidden at once.
    await job('Looking for copies', 'find_copies', {}, { cancel: true, kind: 'scan' });
    if (view.once && box.isConnected) reload();
  } });
  const drawStyles = async () => {
    const all = await ask('styles') ?? [];
    if (!all.some((s) => s.id === view.style)) view.style = '';
    style.replaceChildren(h('option', { value: '' }, 'All styles'), ...all.map((s) => h('option', { value: s.id }, `${s.name} (${s.tracks.toLocaleString('en')})`)));
    style.value = view.style;
  };
  const found = h('span', { class: 'dim', role: 'status' });
  const columns = [
    ['review', 'Check'], ['artist', 'Artist'], ['title', 'Title'], [null, 'Waveform'], ['bpm', 'BPM'],
    ['key', 'Key'], ['energy', 'Energy'], [null, 'Cues'], [null, 'Length'], [null, 'Deck'],
  ];
  const head = h('div', { class: 'tr head', role: 'row' });
  const spacer = h('div', { class: 'spacer' });
  const scroller = h('div', { class: 'scroll', tabindex: '0', role: 'rowgroup', 'aria-label': 'Tracks. Arrows choose, Shift adds, Ctrl+A chooses all, Enter edits, A and B load on a deck, Shift+F10 opens the menu.' }, spacer);
  const grid = h('div', { class: 'table', role: 'grid', 'aria-multiselectable': 'true' }, head, scroller);
  const editor = h('aside', { class: 'editor', 'aria-label': 'Selected track' });

  const drawHead = () => head.replaceChildren(...columns.map(([by, label]) =>
    h('div', {
      role: 'columnheader',
      'aria-sort': view.sort === by ? (view.descending ? 'descending' : 'ascending') : null,
    }, by ? h('button', {
      type: 'button',
      class: 'plain',
      onclick: () => {
        view.descending = view.sort === by && !view.descending;
        view.sort = by;
        drawHead();
        reload();
      },
    }, label, view.sort === by ? (view.descending ? ' ▼' : ' ▲') : '') : label)));

  const rowAt = (i) => pages.get(Math.floor(i / PAGE))?.[i % PAGE];
  const request = () => ({ search: view.search, review: view.review, style: view.style, once: view.once, sort: view.sort, descending: view.descending });
  const fetchPage = (page) => ask('tracks', { ...request(), offset: page * PAGE, limit: PAGE });

  function sizes() {
    anything.textContent = `Anything to check (${app.state.review})`;
    found.textContent = `${count(total, 'track')}${picked.size > 1 ? `, ${picked.size} selected` : ''}`;
    spacer.style.height = `${total * ROW}px`;
  }

  async function load(page) {
    if (pages.has(page)) return;
    pages.set(page, []);
    const mine = generation;
    const answer = await fetchPage(page);
    if (mine !== generation || !answer) return;
    pages.set(page, answer.rows);
    total = answer.total;
    sizes();
    draw();
  }

  const visible = () => {
    const first = Math.max(0, Math.floor(scroller.scrollTop / ROW) - 5);
    return [first, Math.min(total, first + Math.ceil(scroller.clientHeight / ROW) + 10)];
  };

  /** The nodes of a row are made once, so that focus and hover stay while others change. */
  function element(row) {
    let el = drawn.get(row);
    if (el) return el;
    const more = h('button', {
      type: 'button',
      class: 'plain',
      title: 'Actions',
      'aria-haspopup': 'menu',
      'aria-label': `Actions for ${trackName(row)}`,
      onclick: (e) => {
        e.stopPropagation();
        const at = more.getBoundingClientRect();
        menu(el.index, { x: at.left, y: at.bottom }, () => (more.isConnected ? more : scroller));
      },
    }, '...');
    el = h('div', { class: 'tr', role: 'row', onclick: (e) => click(el.index, e) },
      h('div', {}, row.review ? h('span', { class: 'mark', title: row.review }, 'check') : null),
      h('div', {}, row.artist),
      h('div', { title: `${row.folder}/${row.file}` }, row.title || row.file),
      h('div', {}, row.wave ? waveform(row.wave) : null),
      h('div', { class: 'num' }, row.bpm?.toFixed(2) ?? '-'),
      h('div', {}, keyChip(row.key, row.key_source, row.guess)),
      h('div', {}, energy(row.energy)),
      h('div', { class: 'num' }, row.cues || '-'),
      h('div', { class: 'num' }, minutes(row.seconds)),
      h('div', { class: 'actions' }, deckButtons(row, -1), more));
    drawn.set(row, el);
    return el;
  }

  function draw() {
    const [first, last] = visible();
    for (let p = Math.floor(first / PAGE); p <= Math.floor(Math.max(first, last - 1) / PAGE); p++) load(p);
    const rows = [];
    for (let i = first; i < last; i++) {
      const row = rowAt(i);
      if (!row) continue;
      const el = element(row);
      el.index = i;
      el.classList.toggle('selected', picked.has(row.id));
      el.classList.toggle('cursor', row.id === cursorId && picked.size > 1);
      el.setAttribute('aria-selected', String(picked.has(row.id)));
      el.setAttribute('aria-rowindex', i + 1);
      el.style.top = `${i * ROW}px`;
      rows.push(el);
    }
    const focused = spacer.contains(document.activeElement) ? document.activeElement : null;
    const keep = new Set(rows);
    for (const old of [...spacer.children]) if (!keep.has(old)) old.remove();
    for (const el of rows) if (el.parentNode !== spacer) spacer.append(el);
    if (focused && !focused.isConnected) {
      const same = spacer.querySelector(`[aria-label="${CSS.escape(focused.getAttribute('aria-label') ?? '')}"]`);
      (same ?? scroller).focus({ preventScroll: true });
    }
    if (!total && !spacer.childElementCount) spacer.replaceChildren(h('p', { class: 'dim pad' }, 'No track matches.'));
  }

  function energy(value) {
    if (value === null) return '-';
    const bar = h('span', { class: 'energy', title: `Energy ${value} of 10 among tracks of ${view.style ? 'the chosen style' : 'its style'}` }, h('span', {}));
    bar.firstChild.style.width = `${value * 10}%`;
    return h('span', { class: 'row tight' }, bar, String(value));
  }

  /** The ids of the rows from a to b, also of pages that were never shown. */
  async function between(a, b) {
    const [low, high] = [Math.min(a, b), Math.max(a, b)];
    const ids = [];
    for (let i = low; i <= high && rowAt(i); i++) ids.push(rowAt(i).id);
    if (ids.length === high - low + 1) return ids;
    return (await ask('track_ids', request()))?.slice(low, high + 1) ?? [];
  }

  async function select(i, { add = false, range = false } = {}) {
    const row = rowAt(i);
    if (i < 0 || i >= total || !row) return;
    if (range && anchor >= 0) picked = new Set(await between(anchor, i));
    else {
      anchor = i;
      if (!add) picked = new Set([row.id]);
      else if (!picked.delete(row.id)) picked.add(row.id);
    }
    cursor = i;
    cursorId = row.id;
    chosen = row;
    const top = i * ROW;
    if (top < scroller.scrollTop) scroller.scrollTop = top;
    if (top + ROW > scroller.scrollTop + scroller.clientHeight) scroller.scrollTop = top + ROW - scroller.clientHeight;
    sizes();
    draw();
    edit(row);
  }

  const click = (i, e) => select(i, { add: e.ctrlKey || e.metaKey, range: e.shiftKey });

  /** Actions for the row, and for all chosen rows when it is one of them. */
  async function menu(i, at, back) {
    const row = rowAt(i);
    if (!row) return;
    if (!picked.has(row.id)) await select(i);
    const ids = [...picked];
    const what = ids.length > 1 ? ` (${ids.length} tracks)` : '';
    const change = async (changes) => fresh(await ask('edit_track', { id: row.id, ...changes }));
    /** In the order of the table, not of the clicks. */
    const inOrder = async () => {
      if (ids.length < 2) return ids;
      const place = new Map((await ask('track_ids', request()) ?? []).map((id, at) => [id, at]));
      return ids.toSorted((a, b) => place.get(a) - place.get(b));
    };
    const useInSetBuilder = async () => {
      const n = useInSet(await notInSet(await inOrder()));
      drawPicked();
      message(`${count(n, 'track')} ${n === 1 ? 'is' : 'are'} picked for the set builder.`, 'note');
    };
    openMenu(`Actions for ${trackName(row)}`, [
      [`Analyse now${what}`, () => analyse({ ids })],
      [`Analyse with a BPM range...${what}`, async () => analyse(await analyseDialog(ids))],
      [`Tags...${what}`, () => tagDialog(ids, trackName(row))],
      [`Add to playlist...${what}`, async () => addToPlaylist(await inOrder())],
      [`Use in set builder${what}`, useInSetBuilder],
      ['Load on deck A', () => loadDeck(0, row)],
      ['Load on deck B', () => loadDeck(1, row)],
      ['Halve BPM', () => change({ half: true })],
      ['Double BPM', () => change({ double: true })],
    ], at, back);
  }

  /** A row with new values takes the place of the old one. */
  function replace(row) {
    for (const rows of pages.values()) {
      const i = rows.findIndex((r) => r.id === row.id);
      if (i >= 0) rows[i] = row;
    }
  }

  function fresh(row) {
    if (!row) return;
    replace(row);
    draw();
    if (row.id === cursorId) edit(row);
    app.refresh();
  }

  function edit(row) {
    dirty = false;
    if (!row) {
      editor.replaceChildren(h('p', { class: 'dim' }, 'Choose a track to correct its BPM, first beat or key.'));
      return;
    }
    const bpm = h('input', { type: 'number', step: '0.01', min: '20', max: '400', value: row.bpm?.toFixed(2) ?? '' });
    const first = h('input', { type: 'number', step: '1', min: '0', value: row.first_beat_ms === null ? '' : Math.round(row.first_beat_ms) });
    const key = h('select', {}, h('option', { value: '' }, 'none'), KEYS.map((k) => h('option', { value: k }, k)));
    key.value = row.key ?? '';
    const change = async (changes) => fresh(await ask('edit_track', { id: row.id, ...changes }));
    const save = (e) => {
      e.preventDefault();
      const changes = {};
      if (bpm.value && bpm.value !== (row.bpm?.toFixed(2) ?? '')) changes.bpm = Number(bpm.value);
      if (first.value && Number(first.value) !== Math.round(row.first_beat_ms)) changes.first_beat_ms = Number(first.value);
      if (key.value && key.value !== row.key) changes.key = key.value;
      if (Object.keys(changes).length) change(changes);
    };
    const button = (label, changes) => h('button', { type: 'button', onclick: () => change(changes) }, label);
    editor.replaceChildren(...[
      h('h2', {}, trackName(row)),
      h('p', { class: 'path dim' }, `${row.folder}/${row.file}`),
      picked.size > 1 ? h('p', { class: 'dim' }, `${picked.size} tracks selected. Right click or Shift+F10 analyses them all, adds them to a playlist or uses them in the set builder.`) : null,
      row.review ? h('p', { class: 'warn' }, `Please check. ${row.review}`) : null,
      h('form', { onsubmit: save, oninput: () => (dirty = true) },
        h('label', { class: 'field' }, 'BPM', bpm),
        h('div', { class: 'row' }, button('Half', { half: true }), button('Double', { double: true })),
        h('label', { class: 'field' }, 'First beat of a bar, in ms', first),
        h('div', { class: 'row' }, button('10 ms earlier', { nudge_ms: -10 }), button('10 ms later', { nudge_ms: 10 })),
        h('label', { class: 'field' }, 'Key', key),
        row.key ? h('p', { class: row.guess ? 'warn' : 'dim' }, `This key is ${keySource(row.key_source, row.guess)}.`) : null,
        h('div', { class: 'row' }, h('button', { type: 'submit', class: 'primary' }, 'Save'))),
      h('p', { class: 'hint' }, 'What you save is kept when the track is analysed again.'),
      h('div', { class: 'row' },
        h('button', { type: 'button', onclick: () => analyse({ ids: [row.id] }) }, 'Analyse this track again'),
        h('button', { type: 'button', onclick: async () => analyse(await analyseDialog([row.id])) }, 'With a BPM range...')),
    ].filter(Boolean));
  }

  async function reload() {
    generation++;
    pages.clear();
    cursor = anchor = -1;
    cursorId = chosen = null;
    picked = new Set();
    scroller.scrollTop = 0;
    edit(null);
    await load(0);
  }

  /** Fetches the rows in view again; scroll, choice and editor stay. */
  async function freshen(ended) {
    // Rows sorted by what the analysis changes must not move under the pointer before it ends.
    if (!ended && isRunning('analyze') && ['bpm', 'key', 'energy', 'review'].includes(view.sort)) return;
    const mine = ++generation;
    const [first, last] = visible();
    const wanted = [];
    for (let p = Math.floor(first / PAGE); p <= Math.floor(Math.max(first, last - 1) / PAGE); p++) wanted.push(p);
    const answers = await Promise.all(wanted.map(fetchPage));
    if (mine !== generation || answers.some((a) => !a)) return;
    pages = new Map(wanted.map((p, i) => [p, answers[i].rows]));
    total = answers[0].total;
    for (const [p, rows] of pages) {
      const i = rows.findIndex((r) => r.id === cursorId);
      if (i < 0) continue;
      if (cursor === anchor) anchor = p * PAGE + i;
      cursor = p * PAGE + i;
      if (!dirty && !editor.contains(document.activeElement)) edit(rows[i]);
    }
    sizes();
    draw();
  }

  search.addEventListener('input', () => {
    view.search = search.value;
    reload();
  });
  review.addEventListener('change', () => {
    view.review = review.value;
    reload();
  });
  style.addEventListener('change', () => {
    view.style = style.value;
    reload();
  });
  scroller.addEventListener('scroll', () => {
    view.scroll = scroller.scrollTop;
    draw();
  });
  const atCursor = () => {
    const box = scroller.getBoundingClientRect();
    return { x: box.left + 80, y: box.top + Math.max(0, cursor * ROW - scroller.scrollTop) + ROW };
  };
  scroller.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const el = e.target.closest?.('.tr');
    const i = el ? el.index : cursor;
    menu(i, el ? { x: e.clientX, y: e.clientY } : atCursor(), () => scroller);
  });
  scroller.addEventListener('keydown', async (e) => {
    if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
      e.preventDefault();
      menu(cursor, atCursor(), () => scroller);
      return;
    }
    if (e.key === 'a' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      picked = new Set(await ask('track_ids', request()) ?? []);
      sizes();
      draw();
      if (rowAt(cursor) && !dirty) edit(rowAt(cursor));
      return;
    }
    const page = Math.floor(scroller.clientHeight / ROW);
    const to = { ArrowDown: cursor + 1, ArrowUp: cursor - 1, PageDown: cursor + page, PageUp: cursor - page, Home: 0, End: total - 1 }[e.key];
    if (to !== undefined) {
      e.preventDefault();
      const i = Math.max(0, Math.min(total - 1, to));
      scroller.scrollTop = Math.max(0, i * ROW - scroller.clientHeight / 2);
      await load(Math.floor(i / PAGE));
      select(i, { range: e.shiftKey });
    } else if (e.key === 'Enter' && e.target === scroller) editor.querySelector('input')?.focus();
    else if ((e.key === 'a' || e.key === 'b') && !e.ctrlKey && rowAt(cursor)) loadDeck('ab'.indexOf(e.key), rowAt(cursor));
  });
  new ResizeObserver(draw).observe(scroller);

  box.append(
    h('div', { class: 'row toolbar' },
      h('label', { class: 'grow' }, h('span', { class: 'sr' }, 'Search tracks'), search),
      h('label', { class: 'check', title: 'Shows one row for all files of a track: exactly the same audio, or the same artist, title and length. No file is changed.' }, once, 'Hide duplicates'),
      h('label', { class: 'check' }, 'Style', style),
      h('label', { class: 'check' }, 'Show', review),
      found),
    h('div', { class: 'split' }, grid, editor));
  drawHead();
  sizes();
  edit(null);
  const back = view.scroll;
  drawStyles().then(() => load(0)).then(() => {
    scroller.scrollTop = back;
    draw();
  });

  hooks.selectedTrack = () => (box.isConnected ? chosen : null);

  return {
    freshen,
    // At most four redraws a second, however fast the results come.
    row: (row) => {
      replace(row);
      redraw ??= setTimeout(() => {
        redraw = null;
        draw();
        const now = rowAt(cursor);
        if (now?.id === cursorId && !dirty && !editor.contains(document.activeElement)) edit(now);
      }, 250);
    },
  };
}
