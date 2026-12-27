import { app, ask, chooseFolder, chooseHome, job, message, trackName } from './app.js';
import { count, empty, h, keyChip, keySource, minutes } from './dom.js';
import { deckButtons, loadDeck } from './decks.js';

const ROW = 32;
const PAGE = 200;
const KEYS = Array.from({ length: 12 }, (_, i) => [`${i + 1}A`, `${i + 1}B`]).flat();

// Kept when the user goes to another screen and back.
const view = { search: '', review: '', sort: 'artist', descending: false, scroll: 0, folders: [] };

export async function library(box) {
  if (!app.state.home_exists) {
    box.append(empty('Choose the master folder first',
      `${app.state.home} is not there. The master folder is where every track will live exactly once. Connect its drive, or choose another folder.`,
      h('button', { type: 'button', class: 'primary', onclick: chooseHome }, 'Choose master folder')));
    return;
  }

  const folders = h('ul', { class: 'chips', 'aria-label': 'Folders to scan' });
  const drawFolders = () => folders.replaceChildren(...view.folders.map((path, i) =>
    h('li', {}, path, h('button', {
      type: 'button',
      class: 'plain',
      'aria-label': `Remove ${path}`,
      onclick: () => {
        view.folders.splice(i, 1);
        drawFolders();
      },
    }, 'Remove'))));
  const addFolder = async () => {
    const path = await chooseFolder('Add a folder with music', view.folders.at(-1) ?? '/mnt', 'Add this folder');
    if (path && !view.folders.includes(path)) view.folders.push(path);
    drawFolders();
  };
  const scan = async () => {
    if (!view.folders.length) await addFolder();
    if (!view.folders.length) return;
    const done = await job('Scanning', 'scan', { folders: view.folders }, { cancel: true });
    if (!done) return;
    if (done.cancelled) message('Scan stopped. What was read is kept; scan again to finish.', 'note');
    else {
      message([
        `${count(done.found, 'file')} found, ${done.read} read, ${done.unchanged} unchanged, ${done.left_out} left out, ${done.broken} could not be read, ${done.missing} now missing.`,
        ...done.warnings.slice(0, 8),
      ].join('\n'), 'note');
    }
    await app.refresh(true);
  };
  const analyse = async (ids) => {
    const done = await job('Analysing', 'analyze', { ids }, { cancel: true });
    if (!done) return;
    const why = done.failed.slice(0, 8).map((f) => `${f.file}: ${f.why}`);
    message([`${done.done} of ${done.total} analysed, ${done.failed.length} failed.${done.cancelled ? ' Stopped.' : ''}`, ...why].join('\n'), 'note');
    await app.refresh(true);
  };

  const toolbar = h('div', { class: 'row toolbar' },
    h('button', { type: 'button', onclick: addFolder }, 'Add folder'),
    h('button', { type: 'button', onclick: scan }, 'Scan folders'),
    h('button', { type: 'button', onclick: () => analyse([]), disabled: !app.state.tracks }, 'Analyse new tracks'),
    h('span', { class: 'hint' }, 'Scanning and analysing never change a music file.'));
  drawFolders();
  box.append(h('h1', {}, 'Library'), toolbar, folders);

  if (!app.state.tracks) {
    box.append(empty('No tracks yet',
      'Add a folder with music, then scan it. dj-organizer only reads the files and notes what it finds.',
      h('button', { type: 'button', class: 'primary', onclick: addFolder }, 'Add folder')));
    return;
  }
  table(box, analyse);
}

function table(box, analyse) {
  const pages = new Map();
  let total = 0;
  let generation = 0;
  let selected = -1;

  const search = h('input', { type: 'search', value: view.search, placeholder: 'Artist, title, folder or key', spellcheck: 'false' });
  const review = h('select', {}, [
    ['', 'All tracks'], ['any', `Anything to check (${app.state.review})`], ['key', 'Key to check'],
    ['grid', 'Beatgrid to check'], ['bpm', 'BPM to check'],
  ].map(([value, label]) => h('option', { value }, label)));
  review.value = view.review;
  const found = h('span', { class: 'dim', role: 'status' });
  const columns = [
    ['review', 'Check'], ['artist', 'Artist'], ['title', 'Title'], ['bpm', 'BPM'],
    ['key', 'Key'], ['energy', 'Energy'], [null, 'Length'], [null, 'Deck'],
  ];
  const head = h('div', { class: 'tr head', role: 'row' });
  const spacer = h('div', { class: 'spacer' });
  const scroller = h('div', { class: 'scroll', tabindex: '0', role: 'rowgroup', 'aria-label': 'Tracks. Arrows choose, Enter edits, A and B load on a deck.' }, spacer);
  const grid = h('div', { class: 'table', role: 'grid' }, head, scroller);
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

  async function load(page) {
    if (pages.has(page)) return;
    pages.set(page, []);
    const mine = generation;
    const answer = await ask('tracks', {
      search: view.search, review: view.review, sort: view.sort,
      descending: view.descending, offset: page * PAGE, limit: PAGE,
    });
    if (mine !== generation || !answer) return;
    pages.set(page, answer.rows);
    total = answer.total;
    found.textContent = count(total, 'track');
    spacer.style.height = `${total * ROW}px`;
    draw();
  }

  function draw() {
    const first = Math.max(0, Math.floor(scroller.scrollTop / ROW) - 5);
    const last = Math.min(total, first + Math.ceil(scroller.clientHeight / ROW) + 10);
    for (let p = Math.floor(first / PAGE); p <= Math.floor(Math.max(first, last - 1) / PAGE); p++) load(p);
    const rows = [];
    for (let i = first; i < last; i++) {
      const row = rowAt(i);
      if (!row) continue;
      const el = h('div', {
        class: `tr${i === selected ? ' selected' : ''}`,
        role: 'row',
        'aria-selected': String(i === selected),
        'aria-rowindex': i + 1,
        onclick: () => select(i),
      },
      h('div', {}, row.review ? h('span', { class: 'mark', title: row.review }, 'check') : null),
      h('div', {}, row.artist),
      h('div', { title: `${row.folder}/${row.file}` }, row.title || row.file),
      h('div', { class: 'num' }, row.bpm?.toFixed(2) ?? '-'),
      h('div', {}, keyChip(row.key, row.key_source, row.guess)),
      h('div', {}, energy(row.energy)),
      h('div', { class: 'num' }, minutes(row.seconds)),
      h('div', {}, deckButtons(row, -1)));
      el.style.top = `${i * ROW}px`;
      rows.push(el);
    }
    spacer.replaceChildren(...rows);
  }

  function energy(value) {
    if (value === null) return '-';
    const bar = h('span', { class: 'energy', title: `Energy ${value} of 10` }, h('span', {}));
    bar.firstChild.style.width = `${value * 10}%`;
    return h('span', { class: 'row tight' }, bar, String(value));
  }

  function select(i) {
    if (i < 0 || i >= total || !rowAt(i)) return;
    selected = i;
    const top = i * ROW;
    if (top < scroller.scrollTop) scroller.scrollTop = top;
    if (top + ROW > scroller.scrollTop + scroller.clientHeight) scroller.scrollTop = top + ROW - scroller.clientHeight;
    draw();
    edit(rowAt(i));
  }

  function edit(row) {
    if (!row) {
      editor.replaceChildren(h('p', { class: 'dim' }, 'Choose a track to correct its BPM, first beat or key.'));
      return;
    }
    const bpm = h('input', { type: 'number', step: '0.01', min: '20', max: '400', value: row.bpm?.toFixed(2) ?? '' });
    const first = h('input', { type: 'number', step: '1', min: '0', value: row.first_beat_ms === null ? '' : Math.round(row.first_beat_ms) });
    const key = h('select', {}, h('option', { value: '' }, 'none'), KEYS.map((k) => h('option', { value: k }, k)));
    key.value = row.key ?? '';
    const change = async (changes) => {
      const fresh = await ask('edit_track', { id: row.id, ...changes });
      if (!fresh) return;
      pages.get(Math.floor(selected / PAGE))[selected % PAGE] = fresh;
      draw();
      edit(fresh);
      app.refresh();
    };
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
      row.review ? h('p', { class: 'warn' }, `Please check. ${row.review}`) : null,
      h('form', { onsubmit: save },
        h('label', { class: 'field' }, 'BPM', bpm),
        h('div', { class: 'row' }, button('Half', { half: true }), button('Double', { double: true })),
        h('label', { class: 'field' }, 'First beat of a bar, in ms', first),
        h('div', { class: 'row' }, button('10 ms earlier', { nudge_ms: -10 }), button('10 ms later', { nudge_ms: 10 })),
        h('label', { class: 'field' }, 'Key', key),
        row.key ? h('p', { class: row.guess ? 'warn' : 'dim' }, `This key is ${keySource(row.key_source, row.guess)}.`) : null,
        h('div', { class: 'row' }, h('button', { type: 'submit', class: 'primary' }, 'Save'))),
      h('p', { class: 'hint' }, 'What you save is kept when the track is analysed again.'),
      h('button', { type: 'button', onclick: () => analyse([row.id]) }, 'Analyse this track again'),
    ].filter(Boolean));
  }

  async function reload() {
    generation++;
    pages.clear();
    selected = -1;
    scroller.scrollTop = 0;
    edit(null);
    await load(0);
  }

  search.addEventListener('input', () => {
    view.search = search.value;
    reload();
  });
  review.addEventListener('change', () => {
    view.review = review.value;
    reload();
  });
  scroller.addEventListener('scroll', () => {
    view.scroll = scroller.scrollTop;
    draw();
  });
  scroller.addEventListener('keydown', (e) => {
    const page = Math.floor(scroller.clientHeight / ROW);
    const to = { ArrowDown: selected + 1, ArrowUp: selected - 1, PageDown: selected + page, PageUp: selected - page, Home: 0, End: total - 1 }[e.key];
    if (to !== undefined) {
      e.preventDefault();
      const i = Math.max(0, Math.min(total - 1, to));
      scroller.scrollTop = Math.max(0, i * ROW - scroller.clientHeight / 2);
      load(Math.floor(i / PAGE)).then(() => select(i));
    } else if (e.key === 'Enter') editor.querySelector('input')?.focus();
    else if ('ab'.includes(e.key) && !e.ctrlKey && rowAt(selected)) loadDeck('ab'.indexOf(e.key), rowAt(selected));
  });
  new ResizeObserver(draw).observe(scroller);

  box.append(
    h('div', { class: 'row toolbar' },
      h('label', { class: 'grow' }, h('span', { class: 'sr' }, 'Search tracks'), search),
      h('label', { class: 'check' }, 'Show', review),
      found),
    h('div', { class: 'split' }, grid, editor));
  drawHead();
  edit(null);
  const back = view.scroll;
  load(0).then(() => {
    scroller.scrollTop = back;
    if (total === 0) spacer.replaceChildren(h('p', { class: 'dim pad' }, 'No track matches.'));
    else draw();
  });
}
