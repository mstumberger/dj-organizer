import { app, ask, chooseHome, job, message, pickTrack, trackName } from './app.js';
import { count, empty, h, keyChip, keySource, minutes, svg } from './dom.js';
import { deckButtons, mixButtons, mixFrom } from './decks.js';

const view = {
  from: '', unit: 'minutes', length: 60, start: '', end: '', step: 3, tempo: true, trusted: false,
  first: null, last: null, set: null, locks: new Set(), exclude: [], seed: 0, name: '', home: null,
};

export async function sets(box) {
  if (!app.state.home_exists || !app.state.tracks) {
    box.append(empty('Nothing to build from yet', 'Choose the master folder, scan your music and analyse it in the Library.',
      app.state.home_exists
        ? h('button', { type: 'button', class: 'primary', onclick: () => app.go('library') }, 'Go to Library')
        : h('button', { type: 'button', class: 'primary', onclick: chooseHome }, 'Choose master folder')));
    return;
  }
  if (view.home !== app.state.home) Object.assign(view, { home: app.state.home, first: null, last: null, set: null, exclude: [], from: '' });
  const lists = (await ask('playlists', {})) ?? [];
  if (!lists.some((l) => String(l.id) === view.from)) view.from = '';

  const result = h('div', {});
  const input = (name, attrs) => h('input', { ...attrs, value: view[name], oninput: (e) => (view[name] = e.target.value) });
  const select = (name, options) => {
    const el = h('select', { onchange: () => (view[name] = el.value) }, options.map(([v, label]) => h('option', { value: v }, label)));
    el.value = view[name];
    return el;
  };
  const pinned = (name, label) => {
    const button = h('button', { type: 'button' }, view[name] ? trackName(view[name]) : 'Any track');
    const clear = h('button', { type: 'button', class: 'plain', hidden: !view[name] }, 'Clear');
    button.addEventListener('click', async () => {
      const row = await pickTrack(label);
      if (!row) return;
      view[name] = row;
      button.textContent = trackName(row);
      clear.hidden = false;
    });
    clear.addEventListener('click', () => {
      view[name] = null;
      button.textContent = 'Any track';
      clear.hidden = true;
    });
    return h('div', { class: 'field' }, label, h('div', { class: 'row tight' }, button, clear));
  };

  const run = async (extra = {}) => {
    const number = (v) => (v === '' ? null : Number(v));
    const made = await job('Building the set', 'build_set', {
      from: view.from ? Number(view.from) : null,
      tracks: view.unit === 'tracks' ? Math.round(Number(view.length)) : null,
      minutes: view.unit === 'minutes' ? Number(view.length) : null,
      start_bpm: number(view.start),
      end_bpm: number(view.end),
      max_step: Number(view.step),
      first: view.first?.id ?? null,
      last: view.last?.id ?? null,
      master_tempo: view.tempo,
      trusted_keys: view.trusted,
      seed: view.seed,
      locks: [],
      exclude: view.exclude,
      ...extra,
    });
    if (!made) return false;
    view.set = made;
    if (result.isConnected) show();
    else app.refresh(true);
    return true;
  };
  const build = (e) => {
    e.preventDefault();
    view.locks.clear();
    view.exclude = [];
    run();
  };
  const locked = (except) => view.set.slots
    .map((s, i) => ({ position: i + 1, id: s.id }))
    .filter((l) => (except === undefined ? view.locks.has(l.id) : l.position !== except + 1));
  // Other tracks everywhere the user did not lock.
  const again = () => {
    view.seed++;
    run({ locks: locked(), tracks: view.set.slots.length, minutes: null });
  };
  // Only this place changes.
  const swap = async (i) => {
    const old = view.set.slots[i].id;
    view.exclude.push(old);
    view.locks.delete(old);
    const done = await run({ locks: locked(i), tracks: view.set.slots.length, minutes: null, exclude: view.exclude });
    if (!done) view.exclude.pop();
  };
  const save = async (e) => {
    e.preventDefault();
    const done = await ask('save_set', { name: view.name.trim(), ids: view.set.slots.map((s) => s.id) });
    if (!done) return;
    message(`Saved as playlist ${view.name.trim()}.`, 'note');
    app.refresh();
  };

  function show() {
    if (!view.set) {
      result.replaceChildren(h('p', { class: 'dim' }, 'Set the length and press Build set. BPM never falls and every change of key stays in harmony.'));
      return;
    }
    const { slots, left_out: leftOut, untrusted } = view.set;
    const ids = slots.map((s) => s.id);
    const guesses = slots.filter((s) => s.guess).length;
    const total = slots.reduce((sum, s) => sum + (s.seconds ?? 300), 0);
    result.replaceChildren(...[
      h('p', {}, `${count(slots.length, 'track')}, ${Math.round(total / 60)} minutes of audio (mix overlaps not counted).`,
        leftOut ? ` ${count(leftOut, 'track')} without BPM or key left out.` : '',
        untrusted ? ` ${count(untrusted, 'track')} with an unsure key left out.` : ''),
      guesses ? h('p', { class: 'warn' }, `${count(guesses, 'key')} marked ? ${guesses === 1 ? 'is' : 'are'} not sure. Check by ear.`) : null,
      graph(slots),
      h('ol', { class: 'set' }, slots.map((s, i) => h('li', {},
        s.reason ? h('p', { class: 'reason' }, s.reason) : null,
        h('div', { class: 'slot' },
          h('span', { class: 'num dim' }, String(i + 1)),
          h('span', { class: 'grow' }, trackName(s), s.review ? h('span', { class: 'mark', title: s.review }, 'check') : null),
          h('span', { class: 'num' }, `${s.bpm.toFixed(1)} BPM`),
          keyChip(s.key, s.key_source, s.guess),
          h('span', { class: 'dim source' }, keySource(s.key_source, s.guess)),
          h('span', { class: 'num' }, `energy ${s.energy}`),
          h('span', { class: 'num dim' }, minutes(s.seconds)),
          h('label', { class: 'check' }, h('input', {
            type: 'checkbox',
            checked: view.locks.has(s.id),
            onchange: (e) => (e.target.checked ? view.locks.add(s.id) : view.locks.delete(s.id)),
          }), 'Lock'),
          h('button', { type: 'button', onclick: () => swap(i), 'aria-label': `Swap ${trackName(s)}` }, 'Swap'),
          deckButtons(s),
          mixFrom(ids, i, trackName(s)))))),
      h('div', { class: 'row' },
        h('button', { type: 'button', onclick: again }, 'Rebuild, keep locked'),
        mixButtons(ids),
        h('form', { class: 'row', onsubmit: save },
          h('label', { class: 'check' }, 'Name', input('name', { type: 'text', maxlength: '120', required: true })),
          h('button', { type: 'submit', class: 'primary' }, 'Save as playlist'))),
    ].filter(Boolean));
  }

  const form = h('form', { class: 'setform', onsubmit: build },
    h('label', { class: 'field' }, 'Tracks from', select('from', [['', 'Whole library'], ...lists.map((l) => [String(l.id), l.name])])),
    h('div', { class: 'field' }, 'Length', h('div', { class: 'row tight' },
      input('length', { type: 'number', min: '1', step: '1', required: true, 'aria-label': 'Length' }),
      select('unit', [['minutes', 'minutes'], ['tracks', 'tracks']]))),
    h('label', { class: 'field' }, 'Start BPM', input('start', { type: 'number', step: '0.1', min: '20', placeholder: 'any' })),
    h('label', { class: 'field' }, 'End BPM', input('end', { type: 'number', step: '0.1', min: '20', placeholder: 'any' })),
    h('label', { class: 'field' }, 'Largest BPM step, %', input('step', { type: 'number', step: '0.5', min: '0', required: true })),
    pinned('first', 'First track'),
    pinned('last', 'Last track'),
    h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: view.tempo, onchange: (e) => (view.tempo = e.target.checked) }), 'Player uses Master Tempo'),
    h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: view.trusted, onchange: (e) => (view.trusted = e.target.checked) }), 'Leave out unsure keys'),
    h('button', { type: 'submit', class: 'primary' }, 'Build set'));
  box.append(h('h1', {}, 'Set builder'), form, result);
  show();
}

function graph(slots) {
  const [width, height, left, right, top, bottom] = [1000, 180, 48, 12, 14, 22];
  const bpms = slots.map((s) => s.bpm);
  const low = Math.min(...bpms) - 1;
  const high = Math.max(...bpms) + 1;
  const step = (width - left - right) / slots.length;
  const x = (i) => left + step * (i + 0.5);
  const y = (bpm) => top + (height - top - bottom) * (1 - (bpm - low) / (high - low));
  return h('figure', {},
    svg('svg', { viewBox: `0 0 ${width} ${height}`, class: 'graph', role: 'img', 'aria-label': `BPM rises from ${bpms[0].toFixed(1)} to ${bpms.at(-1).toFixed(1)}. Bars show energy.` },
      slots.map((s, i) => {
        const tall = (height - top - bottom) * (s.energy / 10);
        return svg('rect', { x: x(i) - step * 0.35, width: step * 0.7, y: height - bottom - tall, height: tall, class: 'bar' });
      }),
      svg('polyline', { points: slots.map((s, i) => `${x(i)},${y(s.bpm)}`).join(' '), class: 'line' }),
      slots.map((s, i) => svg('circle', { cx: x(i), cy: y(s.bpm), r: 4, class: 'dot' })),
      slots.map((s, i) => svg('text', { x: x(i), y: height - 6, 'text-anchor': 'middle' }, String(i + 1))),
      svg('text', { x: 4, y: y(high - 1) + 4 }, (high - 1).toFixed(0)),
      high - low > 4 ? svg('text', { x: 4, y: y(low + 1) + 4 }, (low + 1).toFixed(0)) : null),
    h('figcaption', { class: 'dim' }, 'Line: BPM. Bars: energy.'));
}
