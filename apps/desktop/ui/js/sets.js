import { app, ask, call, chooseHome, message, pickTrack, trackName } from './app.js';
import { count, empty, h, keyChip, minutes } from './dom.js';
import { deckButtons, mixButtons, mixFrom } from './decks.js';
import { flowEditor, preset, PRESETS } from './flow.js';
import { lengths, seconds, touch } from './length.js';
import { tagManager, tagSelect } from './tags.js';

const VERSIONS = 20;
/** Tracks of this many tries are not taken again when the others are changed. */
const TRIES = 5;
const TIMES = [120, 180, 240];

const remembered = () => {
  const each = Number(localStorage.getItem('set-each'));
  return each >= 10 ? each : null;
};
/** A new set: everything here is saved with it and comes back with undo. */
const fresh = () => ({
  sources: { tags: [], all: false, not_tags: [], playlists: [], played: [] },
  minutes: 60,
  tracks: null,
  each: remembered(),
  given: ['each', 'minutes'],
  times: {},
  start: '',
  end: '',
  step: 3,
  tempo: true,
  trusted: false,
  first: null,
  last: null,
  flow: 'steady',
  wish: null,
  seed: 0,
  tries: [],
  // Tracks the user keeps: position (from 1) and id.
  kept: [],
  slots: null,
  leftOut: 0,
  untrusted: 0,
  // The saved set this one was opened from.
  saved: null,
});

const view = { home: null, tags: false, now: fresh(), versions: [], at: -1, name: '' };
/** Counts requests, so that an answer that comes too late is not shown. */
let asked = 0;

/** Puts children in place of the old ones; gaps are left out. */
const put = (el, ...children) => el.replaceChildren(...children.flat(Infinity).filter((c) => c !== null && c !== undefined && c !== false && c !== ''));
const number = (v) => (v === '' || v === null ? null : Number(v));

export async function sets(box) {
  if (!app.state.home_exists || !app.state.tracks) {
    box.append(empty('Nothing to build from yet', 'Choose the master folder, scan your music and analyse it in the Library.',
      app.state.home_exists
        ? h('button', { type: 'button', class: 'primary', onclick: () => app.go('library') }, 'Go to Library')
        : h('button', { type: 'button', class: 'primary', onclick: chooseHome }, 'Choose master folder')));
    return;
  }
  if (view.home !== app.state.home) Object.assign(view, { home: app.state.home, tags: false, now: fresh(), versions: [], at: -1, name: '' });
  if (view.tags) {
    await tagManager(box, () => {
      view.tags = false;
      box.replaceChildren();
      sets(box);
    });
    return;
  }

  const [lists, tags, saved] = await Promise.all([ask('playlists', {}), ask('tags', {}), ask('saved_sets', {})]);
  let info = null;
  let waiting = null;
  const form = h('form', { class: 'recipe', id: 'recipe', onsubmit: (e) => {
    e.preventDefault();
    search();
  } });
  const usable = h('div', { class: 'usable', role: 'status' });
  const bar = h('div', { class: 'row setbar' });
  const flowRow = h('div', { class: 'row' });
  const trouble = h('div', {});
  const list = h('div', {});
  const flow = flowEditor((wish) => {
    const first = !view.now.wish;
    Object.assign(view.now, { wish, flow: 'own' });
    // The start and end BPM are on the curve now.
    if (first) drawForm();
    drawFlowRow();
    later();
  });

  // ---- what is sent

  const known = () => lengths({ ...view.now }, info?.mean_seconds ?? 0);
  function recipe() {
    const s = view.now;
    const { minutes: long, tracks, each, worked } = known();
    return {
      sources: s.sources,
      // The one worked out is not sent, so that a saved set says which two were given.
      minutes: worked === 'minutes' ? null : long,
      tracks: worked === 'tracks' ? null : tracks,
      each,
      times: s.times,
      start_bpm: number(s.start),
      end_bpm: number(s.end),
      max_step: Number(s.step),
      wish: s.wish ?? { bpm: [], energy: [] },
      first: s.first?.id ?? null,
      last: s.last?.id ?? null,
      locks: s.kept,
      tired: s.tries.flat(),
      trusted_keys: s.trusted,
      master_tempo: s.tempo,
      seed: s.seed,
    };
  }
  const ids = () => view.now.slots.map((s) => s.id);

  /** Remembers the set as it is now; what was undone is forgotten. */
  function commit() {
    view.versions = [...view.versions.slice(0, view.at + 1), structuredClone(view.now)].slice(-VERSIONS - 1);
    view.at = view.versions.length - 1;
  }
  /** Small changes belong to the version they are made in. */
  const note = () => {
    if (view.at >= 0) view.versions[view.at] = structuredClone(view.now);
  };
  const travel = (by) => {
    asked++;
    view.at += by;
    view.now = structuredClone(view.versions[view.at]);
    waiting = null;
    trouble.replaceChildren();
    drawAll();
  };

  // ---- searching

  /** Builds with what is kept. False when no set came out. */
  async function search(change = {}) {
    clearTimeout(waiting);
    const own = ++asked;
    bar.classList.add('searching');
    drawBar();
    let made;
    let error = null;
    try {
      made = await call('build_set', { ...recipe(), ...change });
    } catch (e) {
      error = String(e);
    }
    if (own !== asked || made?.superseded) return false;
    bar.classList.remove('searching');
    trouble.replaceChildren();
    if (!made || made.blocked) {
      trouble.append(made ? blocked(made) : h('p', { class: 'warnbox', role: 'alert' }, error));
      drawBar();
      return false;
    }
    Object.assign(view.now, { slots: made.slots, leftOut: made.left_out, untrusted: made.untrusted });
    commit();
    drawSet();
    return true;
  }
  /** New recommendations come by themselves, once the hand rests. */
  function later() {
    clearTimeout(waiting);
    // The search that runs has the old curve.
    asked++;
    waiting = setTimeout(() => {
      if (box.isConnected) search();
    }, 400);
  }
  async function changeOthers() {
    const s = view.now;
    const before = { seed: s.seed, tries: s.tries };
    const kept = new Set(s.kept.map((k) => k.id));
    s.tries = [...s.tries, ids().filter((id) => !kept.has(id))].slice(-TRIES);
    s.seed++;
    const own = asked + 1;
    if (!(await search({ tracks: s.slots.length })) && own === asked) Object.assign(view.now, before);
  }

  /** The set in a new order or with another track. */
  async function byHand(order) {
    const own = ++asked;
    const seen = await ask('check_set', { recipe: recipe(), ids: order });
    if (!seen || own !== asked) return false;
    const s = view.now;
    s.slots = seen.slots;
    s.kept = s.kept.map((k) => ({ id: k.id, position: order.indexOf(k.id) + 1 })).filter((k) => k.position);
    commit();
    drawSet();
    return true;
  }

  function blocked({ blocked: { from, to, fixes }, why }) {
    const track = (p) => h('strong', {}, `${p.position}. ${p.name}`);
    const apply = (fix) => {
      const s = view.now;
      if (fix.max_step) s.step = fix.max_step;
      if (fix.tracks) Object.assign(s, { tracks: fix.tracks, given: touch(s.given, 'tracks') });
      if (fix.release) release(fix.release);
      if (fix.swap) {
        const place = (id) => s.kept.find((k) => k.id === id);
        const [a, b] = fix.swap.map(place);
        if (!a || !b) return void message('One of the two is set as first or last track. Change that first.', 'note');
        [a.position, b.position] = [b.position, a.position];
      }
      drawForm();
      search();
    };
    const release = (gone) => {
      const s = view.now;
      s.kept = s.kept.filter((k) => !gone.includes(k.id));
      for (const end of ['first', 'last']) if (gone.includes(s[end]?.id)) s[end] = null;
    };
    return h('div', { class: 'warnbox', role: 'alert' },
      from && to ? h('p', {}, 'No set can go from ', track(from), ' to ', track(to), '. These two kept tracks are in the way.')
        : h('p', {}, track(from ?? to), from ? ' leaves no way to the end of the set.' : ' cannot be reached from the start of the set.'),
      h('p', { class: 'dim' }, `${why}. The set below is the one from before.`),
      h('div', { class: 'row' },
        fixes.map((f) => h('button', { type: 'button', onclick: () => apply(f) }, f.label)),
        fixes.length ? null : h('span', {}, 'No small change helps. Use more tracks, or keep fewer.')));
  }

  // ---- the recipe

  let counting = 0;
  async function countUsable() {
    const own = ++counting;
    let seen;
    try {
      seen = await call('set_sources', recipe());
    } catch (error) {
      put(usable, h('p', { class: 'warn' }, String(error)));
      return;
    }
    if (own !== counting) return;
    info = seen;
    const why = [
      [seen.untagged, 'without any tag'],
      [seen.other_tag, 'with other tags'],
      [seen.left_out_tag, 'with a tag you leave out'],
      [seen.played, 'already played'],
      [seen.no_bpm, 'without BPM or key'],
      [seen.unsure, 'with an unsure key'],
    ].filter(([n]) => n);
    put(usable, 
      h('p', {}, h('strong', { class: 'num' }, seen.usable.toLocaleString('en')), ` of ${count(seen.total, 'track')} can be used`),
      why.length ? h('ul', {}, why.map(([n, text]) => h('li', {}, h('span', { class: 'num' }, n.toLocaleString('en')), ` ${text}`))) : '');
    drawLength();
    drawFlow();
  }

  const length = h('div', {});
  function drawLength() {
    const s = view.now;
    const shown = known();
    const typed = (name) => (e) => {
      const value = number(e.target.value);
      if (!(value > 0)) return;
      Object.assign(s, { minutes: shown.minutes, tracks: shown.tracks, [name]: name === 'tracks' ? Math.round(value) : value, given: touch(s.given, name) });
      drawLength();
    };
    const field = (name, label, attrs) => h('label', { class: 'field' }, label,
      h('input', { type: 'number', min: '1', required: true, value: shown[name] ?? '', class: shown.worked === name ? 'worked' : null, title: shown.worked === name ? 'worked out from the other two' : null, onchange: typed(name), ...attrs }));
    const setEach = (value) => {
      if (value === null) localStorage.removeItem('set-each');
      else localStorage.setItem('set-each', String(value));
      Object.assign(s, { minutes: shown.minutes, tracks: shown.tracks, each: value, given: touch(s.given, 'each') });
      drawLength();
    };
    const time = h('input', {
      type: 'text',
      class: `time${shown.worked === 'each' ? ' worked' : ''}`,
      value: shown.each === null ? 'whole' : minutes(shown.each),
      title: 'Minutes and seconds, for example 3:00',
      onchange: () => {
        const value = seconds(time.value);
        if (value === null) message('Write the time as minutes and seconds, for example 3:00.', 'note');
        setEach(value ?? s.each);
      },
    });
    const choice = (value, label) => h('button', { type: 'button', 'aria-pressed': String(shown.each === value), onclick: () => setEach(value) }, label);
    const focus = length.contains(document.activeElement) ? [...length.querySelectorAll('input, button')].indexOf(document.activeElement) : -1;
    put(length,
      h('div', { class: 'three' },
        field('minutes', 'Minutes', { step: 'any' }),
        field('tracks', 'Tracks', { step: '1' }),
        h('label', { class: 'field' }, 'Time each', time)),
      h('div', { class: 'choices', role: 'group', 'aria-label': 'Time planned for each track' }, choice(null, 'Whole'), TIMES.map((t) => choice(t, minutes(t)))),
      h('p', { class: 'hint' }, shown.each === null
        ? 'Whole tracks: their full lengths are added up. The set gets shorter by the length of each transition.'
        : 'A track counts until the next one comes in, so each transition counts once. This is your plan: Preview mix and the decks do not follow it yet.'));
    if (focus >= 0) length.querySelectorAll('input, button')[focus]?.focus();
  }

  function drawForm() {
    const s = view.now;
    const src = s.sources;
    const own = (tags ?? []).filter((t) => t.own);
    const field = (name, attrs) => h('input', { type: 'number', ...attrs, value: s[name], onchange: (e) => {
      s[name] = e.target.value;
      drawFlow();
    } });
    const changed = () => {
      drawForm();
      countUsable();
    };
    const picker = (title, key, all, word) => {
      const there = all.filter((x) => !src[key].includes(x.id));
      return h('div', { class: 'picker' },
        h('div', { class: 'label' }, title),
        h('ul', { class: 'chips' }, src[key].map((id) => {
          const name = all.find((x) => x.id === id)?.name ?? 'deleted';
          return h('li', {}, name, h('button', { type: 'button', class: 'plain', 'aria-label': `Remove ${name} from: ${title}`, onclick: () => {
            src[key] = src[key].filter((x) => x !== id);
            changed();
          } }, 'x'));
        })),
        there.length ? tagSelect(there, word, (id) => {
          src[key] = [...src[key], id];
          changed();
        }, { 'aria-label': `${title}: ${word}` }) : null);
    };
    const pinned = (name, label) => {
      const pick = async () => {
        const row = await pickTrack(label);
        if (!row) return;
        // The name as the set shows it: a file without a title gets one from its file name.
        const seen = await ask('set_sources', { [name]: row.id });
        s[name] = seen?.[name] ?? row;
        drawForm();
      };
      return h('div', { class: 'field' }, label, h('div', { class: 'row tight' },
        h('button', { type: 'button', class: 'pick', onclick: pick }, s[name] ? trackName(s[name]) : 'Any track'),
        s[name] ? h('button', { type: 'button', class: 'plain', 'aria-label': `Clear ${label}`, onclick: () => {
          s[name] = null;
          drawForm();
        } }, 'x') : null));
    };
    const check = (name, label, then = () => {}) => h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: s[name], onchange: (e) => {
      s[name] = e.target.checked;
      then();
    } }), label);
    put(form, 
      h('div', { class: 'row' }, h('h2', { class: 'grow' }, 'Tracks from'),
        h('button', { type: 'button', onclick: () => {
          view.tags = true;
          asked++;
          sets(box);
        } }, 'Tags...')),
      own.length ? [
        h('div', { class: 'two' },
          picker('With tag', 'tags', own, 'Add...'),
          picker('Never with tag', 'not_tags', own, 'Add...')),
        src.tags.length > 1 ? h('div', { class: 'choices', role: 'group', 'aria-label': 'Tags asked for' },
          [[false, 'any of them'], [true, 'all of them']].map(([all, label]) => h('button', { type: 'button', 'aria-pressed': String(src.all === all), onclick: () => {
            src.all = all;
            changed();
          } }, label))) : null,
      ] : h('p', { class: 'hint' }, 'With tags, a schranz set gets no hip hop. Press Tags to accept suggestions or make your own.'),
      lists?.length ? h('div', { class: 'two' },
        picker('From playlists', 'playlists', lists, 'Add...'),
        picker('Not from (played)', 'played', lists, 'Add...')) : null,
      check('trusted', 'Leave out unsure keys', countUsable),
      usable,
      h('h2', {}, 'Length'),
      length,
      h('h2', {}, 'Rules'),
      h('div', { class: 'three' },
        s.wish ? null : [
          h('label', { class: 'field' }, 'Start BPM', field('start', { step: '0.1', min: '20', placeholder: 'any' })),
          h('label', { class: 'field' }, 'End BPM', field('end', { step: '0.1', min: '20', placeholder: 'any' })),
        ],
        h('label', { class: 'field' }, 'Step, %', field('step', { step: '0.5', min: '0', required: true }))),
      pinned('first', 'First track'),
      pinned('last', 'Last track'),
      check('tempo', 'Player uses Master Tempo'));
    drawLength();
  }

  // ---- the flow

  function drawFlowRow() {
    const s = view.now;
    const choose = (name) => {
      const low = number(s.start) ?? info?.bpm[0] ?? 140;
      const high = Math.max(low + 4, number(s.end) ?? info?.bpm[1] ?? 150);
      Object.assign(s, { flow: name, wish: preset(name, low, high) });
      drawForm();
      drawFlowRow();
      drawFlow();
      later();
    };
    const picked = h('select', { 'aria-label': 'Flow', onchange: () => choose(picked.value) },
      PRESETS.map(([name, label]) => h('option', { value: name }, label)),
      s.flow === 'own' ? h('option', { value: 'own' }, 'Drawn by you') : null);
    picked.value = s.flow;
    put(flowRow, h('h2', {}, 'Flow'), picked,
      h('span', { class: 'hint grow' }, s.wish ? 'BPM goes down only where you draw it.' : 'BPM never falls. Move a point to draw your own.'));
  }
  function drawFlow() {
    const s = view.now;
    const slots = s.slots ?? [];
    const low = number(s.start) ?? slots[0]?.bpm ?? info?.bpm[0];
    const high = number(s.end) ?? slots.at(-1)?.bpm ?? info?.bpm[1];
    const line = (a, b) => [{ at: 0, value: a }, { at: 1, value: b }];
    const long = slots.reduce((sum, x) => sum + x.played, 0) || (known().minutes ?? 60) * 60;
    flow.show({
      wish: s.wish,
      guide: low && high ? { bpm: line(Math.round(low * 10) / 10, Math.round(high * 10) / 10), energy: line(1, 10) } : null,
      slots,
      kept: new Set(s.kept.map((k) => k.id)),
      total: long,
    });
  }

  // ---- the set

  function drawBar() {
    const s = view.now;
    const searching = bar.classList.contains('searching');
    const all = s.slots ?? [];
    const keep = (which) => {
      s.kept = which;
      note();
      drawSet();
    };
    const saveAs = async (id) => {
      const name = view.name.trim();
      const done = await ask('save_set', { id, name, ids: ids(), recipe: recipe() });
      if (!done) return;
      message(id ? `${done.name} is saved.` : `Saved as playlist ${done.name}.`, 'note');
      if (done.warnings.length) message(done.warnings.slice(0, 8).join('\n'), 'note');
      s.saved = { id: done.id, name: done.name };
      note();
      view.name = '';
      await app.refresh(true);
    };
    put(bar, [
      h('button', { type: 'submit', form: 'recipe', class: all.length ? null : 'primary' }, all.length ? 'Build again' : 'Build set'),
      h('button', { type: 'button', disabled: view.at < 1, onclick: () => travel(-1), title: 'The set before the last change' }, 'Undo'),
      h('button', { type: 'button', disabled: view.at >= view.versions.length - 1, onclick: () => travel(1) }, 'Redo'),
      all.length ? [
        h('button', { type: 'button', onclick: () => keep(all.map((x, i) => ({ position: i + 1, id: x.id }))) }, 'Keep all'),
        h('button', { type: 'button', disabled: !s.kept.length, onclick: () => keep([]) }, 'Keep none'),
        h('button', { type: 'button', class: 'primary', disabled: s.kept.length >= all.length, onclick: changeOthers },
          s.kept.length ? `Change the other ${all.length - s.kept.length}` : 'Change all'),
      ] : null,
      h('span', { class: 'dim', role: 'status' }, searching ? 'Searching...' : ''),
    ]);
    put(saving, all.length ? [
      s.saved ? h('button', { type: 'button', onclick: () => saveAs(s.saved.id) }, `Save changes to ${s.saved.name}`) : null,
      h('form', { class: 'row', onsubmit: (e) => {
        e.preventDefault();
        saveAs(null);
      } },
      h('input', { type: 'text', maxlength: '120', required: true, value: view.name, placeholder: 'Name', 'aria-label': 'Name of the new playlist', oninput: (e) => (view.name = e.target.value) }),
      h('button', { type: 'submit' }, 'Save as playlist')),
    ] : null);
  }
  const saving = h('div', { class: 'row saving' });

  const off = (value, wanted, digits) => {
    if (wanted === null || wanted === undefined) return null;
    const by = value - wanted;
    const text = `${by > 0 ? '+' : ''}${by.toFixed(digits)}`;
    return h('small', { class: 'offby', title: `your flow asks for ${wanted.toFixed(digits)}` }, Number(by.toFixed(digits)) === 0 ? '=' : text);
  };

  function drawSet() {
    drawBar();
    drawFlow();
    const s = view.now;
    if (!s.slots) {
      put(list, h('p', { class: 'dim' }, 'Choose where the tracks come from and how long the set is, then press Build set. Every change of key stays in harmony.'));
      return;
    }
    const { slots } = s;
    const guesses = slots.filter((x) => x.guess).length;
    const bad = slots.filter((x) => x.problem).length;
    const long = slots.reduce((sum, x) => sum + x.played, 0);
    const mean = (of) => slots.reduce((sum, x) => sum + Math.abs(of(x)), 0) / slots.length;
    const drawn = s.wish ? ` On average ${mean((x) => x.bpm - x.wish_bpm).toFixed(1)} BPM and ${mean((x) => x.energy - x.wish_energy).toFixed(1)} energy off your flow.` : '';
    put(list, [
      h('div', { class: 'row' }, h('span', { class: 'grow' }, `${count(slots.length, 'track')}, ${minutes(long)} ${known().each === null ? 'of whole tracks' : 'planned'}.${drawn}`), mixButtons(ids())),
      bad ? h('p', { class: 'warn' }, `${count(bad, 'step')} marked below ${bad === 1 ? 'breaks' : 'break'} a rule.`) : null,
      guesses ? h('p', { class: 'warn' }, `${count(guesses, 'key')} marked ? ${guesses === 1 ? 'is' : 'are'} not sure. Check by ear.`) : null,
      h('ol', { class: 'setlist' }, slots.map(row)),
    ]);
  }

  function row(x, i) {
    const s = view.now;
    const all = ids();
    const name = trackName(x);
    const kept = s.kept.some((k) => k.id === x.id);
    const under = h('div', { class: 'others' });
    const keep = (on) => {
      s.kept = s.kept.filter((k) => k.id !== x.id);
      if (on) s.kept.push({ position: i + 1, id: x.id });
    };
    const move = async (by, button) => {
      const order = [...all];
      [order[i], order[i + by]] = [order[i + by], order[i]];
      if (!(await byHand(order))) return;
      const again = list.querySelectorAll('.setlist > li')[i + by]?.querySelector(button);
      (again?.disabled ? again.parentElement.querySelector('button:not(:disabled)') : again)?.focus();
    };
    const time = h('input', {
      type: 'text',
      class: `time${s.times[x.id] ? ' own' : ''}`,
      value: minutes(x.played),
      'aria-label': `Time played of ${name}`,
      title: `${s.times[x.id] ? 'Its own time' : 'Planned'}, of ${minutes(x.seconds)}. Write another time, or nothing for the usual one.`,
      onchange: async () => {
        const value = seconds(time.value);
        if (value === null && time.value.trim()) {
          message('Write the time as minutes and seconds, for example 3:00.', 'note');
          time.value = minutes(x.played);
          return;
        }
        if (value === null) delete s.times[x.id];
        else {
          s.times[x.id] = value;
          keep(true);
        }
        await byHand(all);
      },
    });
    const swap = async () => {
      if (under.children.length) return void under.replaceChildren();
      const found = await ask('set_alternatives', { recipe: recipe(), ids: all, position: i + 1 });
      if (!found) return;
      const use = async (id) => {
        const order = [...all];
        order[i] = id;
        keep(false);
        s.kept.push({ position: i + 1, id });
        await byHand(order);
      };
      put(under, 
        h('p', { class: 'hint' }, found.length ? 'What fits best here. The one you take is kept.' : 'No other track can be used here.'),
        h('ul', {}, found.map((o) => h('li', {},
          h('button', { type: 'button', onclick: () => use(o.id), 'aria-label': `Use ${trackName(o)}` }, 'Use'),
          h('div', { class: 'grow' }, h('div', {}, trackName(o)),
            h('div', { class: 'reason' }, [o.reason, o.next && `then ${o.next}`].filter(Boolean).join('; '),
              o.problem || o.next_problem ? h('span', { class: 'bad' }, ` ${[o.problem, o.next_problem].filter(Boolean).join('; ')}`) : null)),
          h('span', { class: 'num' }, o.bpm.toFixed(1), off(o.bpm, o.wish_bpm, 1)),
          keyChip(o.key, o.key_source, o.guess),
          h('span', { class: 'num' }, String(o.energy), off(o.energy, o.wish_energy, 0)),
          deckButtons(o)))));
    };
    return h('li', { class: `${kept ? 'kept' : ''}${x.problem ? ' bad' : ''}` },
      h('div', { class: 'line' },
        h('span', { class: 'num dim' }, String(i + 1)),
        h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: kept, 'aria-label': `Keep ${name}`, onchange: (e) => {
          keep(e.target.checked);
          note();
          drawBar();
          drawFlow();
          e.target.closest('li').classList.toggle('kept', e.target.checked);
        } }), 'Keep'),
        h('div', { class: 'name', title: name }, h('span', {}, name), x.review ? h('span', { class: 'mark', title: x.review }, 'check') : null),
        h('span', { class: 'num' }, x.bpm.toFixed(1), off(x.bpm, x.wish_bpm, 1)),
        keyChip(x.key, x.key_source, x.guess),
        h('span', { class: 'num', title: 'Energy, 1 to 10' }, `E${x.energy}`, off(x.energy, x.wish_energy, 0)),
        time),
      h('div', { class: 'line2' },
        h('div', { class: 'reason grow' }, x.reason, x.problem ? h('span', { class: 'bad' }, ` ${x.problem}`) : null),
        h('span', { class: 'row tight' },
          h('button', { type: 'button', onclick: swap, 'aria-label': `Swap ${name}` }, 'Swap'),
          h('span', { class: 'row tight' },
            h('button', { type: 'button', class: 'plain up', disabled: i === 0, onclick: () => move(-1, '.up'), 'aria-label': `Move up: ${name}` }, 'Up'),
            h('button', { type: 'button', class: 'plain down', disabled: i === all.length - 1, onclick: () => move(1, '.down'), 'aria-label': `Move down: ${name}` }, 'Down')),
          deckButtons(x),
          mixFrom(all, i, name))),
      under);
  }

  // ---- saved sets

  async function open(id) {
    const found = await ask('open_set', { id });
    if (!found) return;
    const r = found.recipe;
    const typed = ['minutes', 'tracks', 'each'].filter((k) => r[k] !== null);
    Object.assign(view, { versions: [], at: -1, name: '' });
    view.now = {
      ...fresh(),
      sources: r.sources,
      minutes: r.minutes ?? 60,
      tracks: r.tracks,
      each: r.each,
      // All three: the time was worked out from the other two.
      given: typed.length === 3 ? ['minutes', 'tracks'] : r.each === null ? ['each', ...typed] : typed,
      times: r.times,
      start: r.start_bpm ?? '',
      end: r.end_bpm ?? '',
      step: r.max_step,
      tempo: r.master_tempo,
      trusted: r.trusted_keys,
      first: found.first,
      last: found.last,
      flow: r.wish.bpm.length ? 'own' : 'steady',
      wish: r.wish.bpm.length ? r.wish : null,
      seed: r.seed,
      tries: r.tired.length ? [r.tired] : [],
      kept: r.locks,
      slots: found.slots,
      saved: { id: found.id, name: found.name },
    };
    commit();
    if (found.notes.length) message(found.notes.join('\n'), 'note');
    trouble.replaceChildren();
    drawAll();
    countUsable();
  }
  const top = h('div', { class: 'row' }, h('h1', { class: 'grow' }, 'Set builder'),
    saved?.length ? tagSelect(saved, 'Open a saved set...', open) : null,
    h('button', { type: 'button', onclick: () => {
      Object.assign(view, { now: fresh(), versions: [], at: -1, name: '' });
      asked++;
      trouble.replaceChildren();
      drawAll();
      countUsable();
    } }, 'New set'));

  function drawAll() {
    bar.classList.remove('searching');
    drawForm();
    drawFlowRow();
    drawSet();
  }
  box.replaceChildren(top, h('div', { class: 'setpage' }, form,
    h('div', { class: 'result' }, flowRow, flow.el, bar, trouble, list, saving)));
  drawAll();
  countUsable();
}
