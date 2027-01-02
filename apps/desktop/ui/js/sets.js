import { app, ask, call, chooseFolder, chooseHome, confirm, dialog, message, trackName } from './app.js';
import { count, empty, folderOf, h, keyChip, minutes } from './dom.js';
import { analyse, watch } from './analyse.js';
import { deckButtons, mixButtons, mixFrom } from './decks.js';
import { drag } from './drag.js';
import { exportFiles } from './exportfiles.js';
import { finder, off } from './finder.js';
import { flowEditor, preset, PRESETS } from './flow.js';
import { lengths, seconds, touch } from './length.js';
import { choose, gather, insert, replace, same, step, without } from './order.js';
import { addToPlaylist, showList } from './playlists.js';
import { setKey } from './setkeys.js';
import { tagManager, tagSelect } from './tags.js';

const VERSIONS = 20;
/** Tracks of this many tries are not taken again when the others are changed. */
const TRIES = 5;
const TIMES = [120, 180, 240];
const OUT = 'Only out of this set. The file, the library and other playlists stay as they are.';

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
  // Tracks taken out by hand: a search does not bring them back.
  removed: [],
  // Tracks the user keeps: position (from 1) and id.
  kept: [],
  // Tracks every set must hold, in any place: their ids.
  around: [],
  slots: null,
  leftOut: 0,
  untrusted: 0,
  // First and last BPM of the line a steady rise follows.
  line: null,
  // The list this was opened from: { id, name, over, gone }. `over`: it is a playlist and no saved set yet,
  // `gone`: how many of its tracks are not shown here.
  saved: null,
  // What the opened list had that is not here: { name, left, by_name }.
  notice: null,
});

const view = { home: null, tags: false, now: fresh(), versions: [], at: -1, name: '', picked: new Set(), wanted: null, folder: '/mnt' };
/** Counts requests, so that an answer that comes too late is not shown. */
let asked = 0;
/** Told what an analysis finds, while the screen is open. */
let analysed = null;
watch((what) => analysed?.(what));
/** The keys of the screen that is open. */
let keys = null;
document.addEventListener('keydown', (e) => keys?.(e));

/** Puts children in place of the old ones; gaps are left out. */
const put = (el, ...children) => el.replaceChildren(...children.flat(Infinity).filter((c) => c !== null && c !== undefined && c !== false && c !== ''));
/** Nothing of the view of another master folder belongs to this one. */
function belong() {
  if (view.home !== app.state.home) Object.assign(view, { home: app.state.home, tags: false, now: fresh(), versions: [], at: -1, name: '', picked: new Set() });
}
/** How many tracks the set is to be built around. */
export function pickedAround() {
  belong();
  return view.now.around.length;
}
/** Adds them to those tracks, and gives how many there are. */
export function useInSet(ids) {
  belong();
  const s = view.now;
  s.around = [...new Set([...s.around, ...ids])];
  s.removed = s.removed.filter((id) => !ids.includes(id));
  return s.around.length;
}
/** The tracks of `ids` the set does not hold yet, each once, copies of a file included. */
export async function notInSet(ids, there = view.now.around) {
  const each = await ask('one_of_each', { ids, there });
  return Array.isArray(each) ? each : ids;
}
/** Opens the set builder; with `only`, these tracks take the place of the ones picked before. */
export function openAround(only = null) {
  if (only) {
    belong();
    view.now.around = [];
    useInSet(only);
  }
  view.tags = false;
  app.go('sets');
}
/** Opens a playlist here, from another screen. */
export function openInSets(id) {
  view.wanted = id;
  app.go('sets');
}
/** What is open here, to come back after a restart of the program. */
export const keepSet = () => (view.home ? { home: view.home, now: view.now, name: view.name } : null);
/** Puts it back when it belongs to this master folder. False when there was no set. */
export function bringSet(kept) {
  if (!kept?.now || kept.home !== app.state?.home) return false;
  const now = { ...fresh(), ...kept.now };
  Object.assign(view, { home: kept.home, now, name: String(kept.name ?? ''), versions: now.slots ? [structuredClone(now)] : [], at: now.slots ? 0 : -1 });
  return Boolean(now.slots);
}
const number = (v) => (v === '' || v === null ? null : Number(v));

export async function sets(box) {
  keys = null;
  if (!app.state.home_exists || !app.state.tracks) {
    box.append(empty('Nothing to build from yet', 'Choose the master folder, scan your music and analyse it in the Library.',
      app.state.home_exists
        ? h('button', { type: 'button', class: 'primary', onclick: () => app.go('library') }, 'Go to Library')
        : h('button', { type: 'button', class: 'primary', onclick: chooseHome }, 'Choose master folder')));
    return;
  }
  belong();
  if (view.wanted) view.tags = false;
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
  // A change by hand is on its way to Rust and back.
  let changing = false;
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
  /** For the preview: how long each track is played. */
  const plannedTimes = () => ({ each: known().each, times: view.now.times });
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
      removed: s.removed,
      around: s.around,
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
    const { removed, around } = view.now;
    view.at += by;
    view.now = structuredClone(view.versions[view.at]);
    waiting = null;
    trouble.replaceChildren();
    drawAll();
    if (!same(removed, view.now.removed) || !same(around, view.now.around)) countUsable();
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
    Object.assign(view.now, { slots: made.slots, line: made.line, leftOut: made.left_out, untrusted: made.untrusted });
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

  /** The set in a new order or with other tracks: one step for Undo. `taken` is a track chosen by hand,
   * `gone` are those removed by hand. */
  async function byHand(order, { taken = null, gone = [] } = {}) {
    if (changing) return false;
    const s = view.now;
    const before = { kept: s.kept, first: s.first, last: s.last, tracks: s.tracks, each: s.each, given: s.given, removed: s.removed, around: s.around };
    const kept = taken === null ? s.kept : [...s.kept.filter((k) => k.id !== taken), { id: taken }];
    s.kept = kept.map((k) => ({ id: k.id, position: order.indexOf(k.id) + 1 })).filter((k) => k.position);
    // What is done by hand goes before the track that was asked for at an end.
    const now = ids();
    for (const [end, at] of [['first', 0], ['last', -1]]) {
      const wanted = s[end]?.id;
      if (order.at(at) !== wanted && (now.at(at) === wanted || order.at(at) === taken || gone.includes(wanted))) s[end] = null;
    }
    // Put back by hand, a track is no longer a removed one.
    s.removed = [...s.removed, ...gone].filter((id) => !order.includes(id));
    // A picked track that was taken out or swapped is no longer asked for; one that is new was not in yet.
    s.around = s.around.filter((id) => order.includes(id) || !now.includes(id));
    // One more or one less changes the length of the set, not the time of each track.
    if (order.length !== s.slots.length) Object.assign(s, { each: known().each, tracks: order.length, given: ['each', 'tracks'] });
    const own = ++asked;
    clearTimeout(waiting);
    bar.classList.remove('searching');
    changing = true;
    const seen = await ask('check_set', { recipe: recipe(), ids: order });
    changing = false;
    if (!seen || own !== asked) {
      Object.assign(s, before);
      return false;
    }
    Object.assign(s, { slots: seen.slots, line: seen.line });
    commit();
    const unpicked = !same(s.around, before.around);
    if (unpicked || s.first !== before.first || s.last !== before.last || s.tracks !== before.tracks) drawForm();
    if (unpicked || !same(s.removed, before.removed)) countUsable();
    trouble.replaceChildren();
    drawSet();
    return true;
  }
  /** `row` of the search box at a place: { row } or { gap }, from 0. */
  async function takeTrack(row, to) {
    const all = ids();
    const order = to.gap === undefined ? replace(all, row.id, to.row) : insert(all, row.id, to.gap);
    if (!same(all, order) && !(await byHand(order, { taken: row.id }))) return;
    focusRow(row.id, '.swap');
  }
  /** Moves tracks together; `focus` is the one whose button was used. */
  async function moveTracks(order, focus, button) {
    if (same(ids(), order) || !(await byHand(order))) return;
    focusRow(focus, button);
  }
  /** Takes tracks out of this set; nothing else changes. */
  async function removeTracks(gone, button) {
    const { left, next } = without(ids(), gone);
    if (!left.length) return void message('A set needs at least one track. Press New set to start again.', 'note');
    if (left.length < ids().length && await byHand(left, { gone })) focusRow(next, button);
  }
  function focusRow(id, button) {
    const el = list.querySelectorAll('.setlist > li')[ids().indexOf(id)]?.querySelector(button);
    (el?.disabled ? el.parentElement.querySelector('button:not(:disabled)') : el)?.focus({ preventScroll: true });
    el?.closest('li').scrollIntoView({ block: 'nearest' });
  }

  function blocked({ blocked: { from, to, fixes }, why }) {
    const track = (p) => h('strong', {}, `${p.position}. ${p.name}`);
    const apply = (fix) => {
      const s = view.now;
      if (fix.max_step) s.step = fix.max_step;
      if (fix.tracks) Object.assign(s, { tracks: fix.tracks, given: touch(s.given, 'tracks') });
      if (fix.release) release(fix.release);
      if (fix.bpm) Object.assign(s, { start: '', end: '' });
      if (fix.swap) {
        const place = (id) => s.kept.find((k) => k.id === id);
        const [a, b] = fix.swap.map(place);
        if (!a || !b) return void message('One of the two is set as first or last track. Change that first.', 'note');
        [a.position, b.position] = [b.position, a.position];
      }
      drawForm();
      if (fix.release) countUsable();
      search();
    };
    const release = (gone) => {
      const s = view.now;
      s.kept = s.kept.filter((k) => !gone.includes(k.id));
      s.around = s.around.filter((id) => !gone.includes(id));
      for (const end of ['first', 'last']) if (gone.includes(s[end]?.id)) s[end] = null;
    };
    return h('div', { class: 'warnbox', role: 'alert' },
      from && to ? h('p', {}, 'No set can go from ', track(from), ' to ', track(to), '. These two kept tracks are in the way.')
        : from || to ? h('p', {}, track(from ?? to), from ? ' leaves no way to the end of the set.' : ' cannot be reached from the start of the set.')
          : h('p', {}, 'No set can hold all the picked tracks.'),
      h('p', { class: 'dim' }, `${why.replace(/\.$/, '')}. The set below is the one from before.`),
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
    drawAround();
    drawWaiting();
    const why = [
      [seen.untagged, 'without any tag'],
      [seen.other_tag, 'with other tags'],
      [seen.left_out_tag, 'with a tag you leave out'],
      [seen.played, 'already played'],
      [seen.no_bpm, 'without BPM or key'],
      [seen.unsure, 'with an unsure key'],
      [seen.copies, 'the same as another track'],
    ].filter(([n]) => n);
    put(usable, 
      h('p', {}, h('strong', { class: 'num' }, seen.usable.toLocaleString('en')), ` of ${count(seen.total, 'track')} can be used`),
      why.length ? h('ul', {}, why.map(([n, text]) => h('li', {}, h('span', { class: 'num' }, n.toLocaleString('en')), ` ${text}`))) : '',
      seen.removed ? h('p', { class: 'dim' }, `${count(seen.removed, 'track')} you removed ${seen.removed === 1 ? 'stays' : 'stay'} out of this set. `,
        h('button', { type: 'button', class: 'plain', onclick: () => {
          view.now.removed = [];
          note();
          countUsable();
        } }, 'Allow again')) : '');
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
        : 'A track counts until the next one comes in, so each transition counts once. Preview mix follows it: it goes over at the end of that time, moved to the nearest place in a main part.'));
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
        const chosen = await searchTrack(label, (row) => row.usable);
        if (!chosen) return;
        s[name] = chosen;
        const back = s.removed.includes(chosen.id);
        s.removed = s.removed.filter((id) => id !== chosen.id);
        drawForm();
        if (back) countUsable();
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
      h('h2', {}, 'Built around'),
      aroundBox,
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
    drawAround();
    drawLength();
  }

  /** The search over all tracks in a dialog: the one taken, or null. */
  async function searchTrack(label, usableHere) {
    const s = view.now;
    let chosen = null;
    const found = finder({
      label: `Search a track for: ${label}`,
      find: (search, again) => ({ recipe: recipe(), ids: s.slots ? ids() : [], place: 'any', search, fresh: again }),
      word: (row) => (usableHere(row) ? 'Use' : null),
      take: (row) => {
        chosen = row;
        found.el.closest('dialog').close();
      },
      close: () => found.el.closest('dialog').close(),
    });
    const done = dialog(label, found.el, [{ label: 'Cancel', value: null }]);
    found.el.closest('dialog').classList.add('wide');
    found.focus();
    await done;
    return chosen;
  }

  const aroundBox = h('div', { class: 'picker' });
  /** The tracks every set holds, named by the last answer of `set_sources`. */
  function drawAround() {
    const s = view.now;
    const changed = () => {
      drawAround();
      countUsable();
      drawSet();
    };
    const add = async () => {
      const row = await searchTrack('Built around', (x) => x.usable && !s.around.includes(x.id));
      if (!row) return;
      const [id] = await notInSet([row.id]);
      if (!id) return void message('This track is picked already.', 'note');
      useInSet([id]);
      changed();
    };
    const chips = s.around.map((id) => {
      const t = info?.around?.find((x) => x.id === id);
      const name = t ? trackName(t) || 'A track that is gone' : '...';
      return h('li', { class: t && !t.usable ? 'bad' : null }, name, t && !t.usable ? h('span', { class: 'why' }, ` ${t.why}`) : null,
        h('button', { type: 'button', class: 'plain', 'aria-label': `Take off: ${name}`, onclick: () => {
          s.around = s.around.filter((x) => x !== id);
          changed();
        } }, 'x'));
    });
    // Redrawn also when the answer comes: the focus stays on the same button, else at its place.
    const named = (b) => b.getAttribute('aria-label') ?? b.textContent;
    const had = aroundBox.contains(document.activeElement) ? document.activeElement : null;
    const at = had ? [...aroundBox.querySelectorAll('button')].indexOf(had) : -1;
    put(aroundBox,
      chips.length ? h('ul', { class: 'chips', 'aria-label': 'Built around' }, chips) : null,
      h('p', { class: 'hint' }, chips.length ? 'Every set built holds all of them.' : 'Tracks that every set must hold. Add them here, or choose Use in set builder in the Library.'),
      h('div', { class: 'row tight' },
        h('button', { type: 'button', onclick: add }, 'Add track...'),
        chips.length ? h('button', { type: 'button', class: 'plain', onclick: () => {
          s.around = [];
          changed();
        } }, 'Clear') : null));
    if (had) {
      const all = [...aroundBox.querySelectorAll('button')];
      (all.find((b) => named(b) === named(had)) ?? all[Math.min(at, all.length - 1)])?.focus();
    }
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
      s.flow === 'own' ? h('option', { value: 'own' }, 'Drawn by you') : null,
      s.flow === 'taken' ? h('option', { value: 'taken' }, 'As the playlist is') : null);
    picked.value = s.flow;
    put(flowRow, h('h2', {}, 'Flow'), picked,
      h('span', { class: 'hint grow' }, s.wish ? 'BPM goes down only where you draw it.' : 'BPM never falls. Move a point to draw your own.'));
  }
  function drawFlow() {
    const s = view.now;
    const slots = s.slots ?? [];
    const low = number(s.start) ?? s.line?.[0] ?? info?.bpm[0];
    const high = number(s.end) ?? s.line?.[1] ?? info?.bpm[1];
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

  /** The set as shown, saved or not. A stick takes the saved list, so that is offered only when it is the same. */
  async function exportSet() {
    const s = view.now;
    const shown = ids();
    const list = s.saved ? await ask('playlist', { id: s.saved.id }) : null;
    const same = list && String(list.tracks.map((t) => t.id)) === String(shown);
    await exportFiles({ name: s.saved?.name ?? (view.name.trim() || 'Set'), ids: shown, saved: same ? s.saved.id : null });
  }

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
      const { gone = 0, over = false } = id ? s.saved : {};
      if (gone && !(await confirm(`Save over ${s.saved.name}?`, [
        `${count(gone, 'track')} of it ${gone === 1 ? 'is' : 'are'} not shown here and will leave the playlist.`,
        'The files stay where they are.',
      ], 'Save changes'))) return;
      const done = await ask('save_set', { id, name, ids: ids(), recipe: recipe(), over });
      if (!done) return;
      showList(done.id);
      message(id ? `${done.name} is saved.` : `Saved as playlist ${done.name}.`, 'note');
      if (done.warnings.length) message(done.warnings.slice(0, 8).join('\n'), 'note');
      s.saved = { id: done.id, name: done.name, gone: 0, over: false };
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
      h('button', { type: 'button', onclick: exportSet }, 'Export...'),
    ] : null);
  }
  const saving = h('div', { class: 'row saving' });
  /** The search box that is open, below the row it belongs to: only one at a time. */
  let opened = null;
  function closeSearch() {
    opened?.where.replaceChildren();
    opened = null;
  }
  /** `place` is "replace" for the track at `i`, or "insert" for a new one before it. Opens or closes. */
  function openSearch(where, place, i, title, back) {
    const again = opened?.where === where && opened.place === place;
    closeSearch();
    if (again) return;
    const to = place === 'replace' ? { row: i } : { gap: i };
    const made = finder({
      label: title,
      find: (search, fresh) => ({ recipe: recipe(), ids: ids(), place, position: i + 1, search, fresh }),
      word: (row) => {
        if (!row.usable || (place === 'replace' && row.at === i + 1)) return null;
        if (row.at) return place === 'replace' ? 'Change places' : 'Move here';
        return place === 'replace' ? 'Use' : 'Add';
      },
      take: (row) => takeTrack(row, to),
      close: () => {
        closeSearch();
        back.focus();
      },
      grab: (e, row, handle) => drag(e, handle, { ...dropping(), label: trackName(row), onto: true, drop: (goal) => takeTrack(row, goal) }),
    });
    opened = { where, place, back };
    where.replaceChildren(h('p', { class: 'hint' }, `${title}. Or drag one onto any track, or between two.`), made.el);
    made.focus();
    made.ready.then(() => where.scrollIntoView({ block: 'nearest' }));
  }
  /** The rows of the set for a drag. An open search box does not count to its row. */
  const dropping = () => ({
    list: list.querySelector('.setlist'),
    scroller: box,
    rows: () => [...list.querySelectorAll('.setlist > li')].map((el) => ({
      el,
      top: el.getBoundingClientRect().top,
      bottom: el.lastElementChild.childElementCount ? el.lastElementChild.getBoundingClientRect().top : el.getBoundingClientRect().bottom,
    })),
  });

  // ---- tracks chosen to be moved together

  const group = (id) => (view.picked.has(id) ? [...view.picked] : [id]);
  const picks = h('span', { class: 'row tight' });
  let lastPick = null;
  function drawPicks() {
    const all = ids();
    list.querySelectorAll('.setlist > li').forEach((li, i) => {
      const on = view.picked.has(all[i]);
      li.classList.toggle('picked', on);
      li.querySelector('.grip').setAttribute('aria-pressed', String(on));
    });
    put(picks, view.picked.size ? [
      h('span', { role: 'status' }, `${count(view.picked.size, 'track')} selected`),
      h('button', { type: 'button', class: 'plain', title: OUT, onclick: () => removeTracks([...view.picked], '.grip') }, 'Remove from set'),
      h('button', { type: 'button', class: 'plain', onclick: clearPicks }, 'Clear'),
    ] : null);
  }
  function clearPicks() {
    view.picked.clear();
    drawPicks();
  }
  /** Only the picked tracks again: a search box that is open stays. */
  function drawWaiting() {
    put(queue, drawQueue());
  }
  function pick(i, range) {
    const all = ids();
    view.picked = choose(all, view.picked, i, lastPick, range);
    lastPick = all[i];
    drawPicks();
  }

  function drawNotice() {
    const n = view.now.notice;
    if (!n) return null;
    const rows = (items, text) => h('ul', { class: 'paths' }, items.map((x) => h('li', {}, text(x))));
    return h('div', { class: 'warnbox notice' },
      n.left.length ? [
        h('p', {}, h('strong', {}, `${count(n.left.length, 'track')} of ${n.name} ${n.left.length === 1 ? 'is' : 'are'} not here:`)),
        rows(n.left, (x) => [x.name, h('span', { class: 'dim' }, ` - ${x.why}`)]),
      ] : null,
      n.by_name.length ? [
        h('p', {}, h('strong', {}, `${count(n.by_name.length, 'track')} found by name and length, not by path. Check ${n.by_name.length === 1 ? 'it' : 'them'}:`)),
        rows(n.by_name, (x) => [x.name, h('span', { class: 'dim' }, ` is ${x.found}`)]),
      ] : null,
      h('button', { type: 'button', onclick: () => {
        view.now.notice = null;
        note();
        drawSet();
      } }, 'Close this list'));
  }

  const queue = h('div', {});
  /** The picked tracks that no set holds yet, in plain sight where the set will be. */
  function drawQueue() {
    const s = view.now;
    const there = new Set(s.slots?.map((x) => x.id));
    const wait = s.around.filter((id) => !there.has(id));
    if (!wait.length) return null;
    const rows = wait.map((id) => info?.around?.find((x) => x.id === id) ?? { id, usable: true, why: '', asked: true });
    const not = rows.filter((t) => !t.usable && t.file).map((t) => t.id);
    return h('div', { class: 'queue' },
      h('div', { class: 'row' },
        h('strong', { class: 'grow' }, s.slots ? `${count(wait.length, 'picked track')} not in this set yet. Press Build again.` : `${count(wait.length, 'track')} picked for this set`),
        not.length ? h('button', { type: 'button', onclick: () => analyse({ ids: not }) }, `Analyse ${count(not.length, 'track')}`) : null,
        h('button', { type: 'button', onclick: () => addToPlaylist(wait) }, 'Add to playlist...')),
      h('ol', { class: 'setlist' }, rows.map((t) => {
        const name = t.asked ? '...' : trackName(t) || 'A track that is gone';
        return h('li', { class: t.usable ? 'around' : 'bad' }, h('div', { class: 'row' },
          h('span', { class: 'grow' }, name, t.usable ? null : h('span', { class: 'bad' }, ` ${t.why}`)),
          h('span', { class: 'num' }, t.bpm?.toFixed(1) ?? '-'),
          keyChip(t.key, t.key_source, t.guess),
          deckButtons(t),
          h('button', { type: 'button', class: 'plain', 'aria-label': `Do not use ${name}`, onclick: () => {
            s.around = s.around.filter((x) => x !== t.id);
            drawAround();
            drawSet();
            countUsable();
          } }, 'Remove')));
      })));
  }

  function drawSet() {
    closeSearch();
    drawBar();
    drawFlow();
    const s = view.now;
    if (!s.slots) {
      drawWaiting();
      put(list, queue, h('p', { class: 'dim' }, s.around.length ? 'Press Build set: these tracks get their places and others are found around them.' : 'Choose where the tracks come from and how long the set is, then press Build set. Every change of key stays in harmony.'));
      return;
    }
    const { slots } = s;
    const below = h('div', { class: 'others' });
    const more = h('button', { type: 'button', onclick: () => openSearch(below, 'insert', slots.length, 'A new last track', more) }, 'Add track...');
    const guesses = slots.filter((x) => x.guess).length;
    const bad = slots.filter((x) => x.problem).length;
    const long = slots.reduce((sum, x) => sum + x.played, 0);
    const mean = (of) => slots.reduce((sum, x) => sum + Math.abs(of(x)), 0) / slots.length;
    const drawn = s.wish ? ` On average ${mean((x) => x.bpm - x.wish_bpm).toFixed(1)} BPM and ${mean((x) => x.energy - x.wish_energy).toFixed(1)} energy off your flow.` : '';
    drawWaiting();
    put(list, [
      queue,
      h('div', { class: 'row' }, h('span', { class: 'grow' }, `${count(slots.length, 'track')}, ${minutes(long)} ${known().each === null ? 'of whole tracks' : 'planned'}.${drawn}`), mixButtons(ids(), plannedTimes)),
      bad ? h('p', { class: 'warn' }, `${count(bad, 'step')} marked below ${bad === 1 ? 'breaks' : 'break'} a rule.`) : null,
      guesses ? h('p', { class: 'warn' }, `${count(guesses, 'key')} marked ? ${guesses === 1 ? 'is' : 'are'} not sure. Check by ear.`) : null,
      drawNotice(),
      h('p', { class: 'hint' }, 'Drag a number to move its track, press it to choose several. Alt+Up and Alt+Down move too. Delete takes them out of this set only, no file is deleted.'),
      h('ol', { class: 'setlist' }, slots.map(row)),
      h('div', { class: 'tail' }, more, below),
      // Always as high, so that no row moves away under the pointer.
      h('div', { class: 'picks' }, picks),
    ]);
    const there = new Set(ids());
    view.picked = new Set([...view.picked].filter((id) => there.has(id)));
    drawPicks();
  }

  function row(x, i) {
    const s = view.now;
    const all = ids();
    const name = trackName(x);
    const kept = s.kept.some((k) => k.id === x.id);
    const around = s.around.includes(x.id);
    const under = h('div', { class: 'others' });
    const keep = (on) => {
      s.kept = s.kept.filter((k) => k.id !== x.id);
      if (on) s.kept.push({ position: i + 1, id: x.id });
    };
    const move = (by, button) => moveTracks(step(all, group(x.id), by), x.id, button);
    const grip = h('button', {
      type: 'button',
      class: 'plain grip num',
      'aria-pressed': 'false',
      'aria-label': `Track ${i + 1}, ${name}: choose to move`,
      title: 'Drag to move. Press to choose more than one, with Shift up to here.',
      onclick: (e) => pick(i, e.shiftKey),
      onpointerdown: (e) => {
        const moved = group(x.id);
        drag(e, grip, {
          ...dropping(),
          label: moved.length > 1 ? `${moved.length} tracks` : name,
          drop: ({ gap }) => moveTracks(gather(all, moved, gap), x.id, '.grip'),
        });
      },
      onkeydown: (e) => {
        const by = { ArrowUp: -1, ArrowDown: 1 }[e.key];
        if (by && e.altKey) move(by, '.grip');
        else if (by) list.querySelectorAll('.grip')[i + by]?.focus();
        else return;
        e.preventDefault();
      },
    }, String(i + 1));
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
    const swap = h('button', { type: 'button', class: 'swap', onclick: () => openSearch(under, 'replace', i, `Instead of ${name}`, swap), 'aria-label': `Swap ${name}` }, 'Swap');
    const add = h('button', { type: 'button', class: 'add', onclick: () => openSearch(under, 'insert', i + 1, `A new track after ${name}`, add), 'aria-label': `Add a track after ${name}` }, 'Add');
    const remove = h('button', { type: 'button', class: 'remove', title: OUT, onclick: () => removeTracks([x.id], '.remove'), 'aria-label': `Remove ${name} from this set` }, 'Remove');
    const lines = h('div', { class: 'both' },
      h('div', { class: 'line' },
        grip,
        h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: kept, 'aria-label': `Keep ${name}`, onchange: (e) => {
          keep(e.target.checked);
          note();
          drawBar();
          drawFlow();
          e.target.closest('li').classList.toggle('kept', e.target.checked);
        } }), 'Keep'),
        h('div', { class: 'name', title: name }, h('span', {}, name), x.review ? h('span', { class: 'mark', title: x.review }, 'check') : null,
          around ? h('span', { class: 'mark', title: 'The set is built around this track' }, 'picked') : null),
        h('span', { class: 'num' }, x.bpm.toFixed(1), off(x.bpm, x.wish_bpm, 1)),
        keyChip(x.key, x.key_source, x.guess),
        h('span', { class: 'num', title: 'Energy, 1 to 10' }, `E${x.energy}`, off(x.energy, x.wish_energy, 0)),
        time),
      h('div', { class: 'line2' },
        h('div', { class: 'reason grow' }, x.reason, x.problem ? h('span', { class: 'bad' }, ` ${x.problem}`) : null),
        h('span', { class: 'row tight' },
          swap,
          add,
          remove,
          h('span', { class: 'row tight' },
            h('button', { type: 'button', class: 'plain up', disabled: i === 0, onclick: () => move(-1, '.up'), 'aria-label': `Move up: ${name}` }, 'Up'),
            h('button', { type: 'button', class: 'plain down', disabled: i === all.length - 1, onclick: () => move(1, '.down'), 'aria-label': `Move down: ${name}` }, 'Down')),
          deckButtons(x),
          mixFrom(all, i, name, plannedTimes))));
    return h('li', { class: `${kept ? 'kept' : ''}${around ? ' around' : ''}${x.problem ? ' bad' : ''}` }, lines, under);
  }

  // ---- saved sets

  async function open(id) {
    const found = await ask('open_set', { id });
    if (!found) return;
    show(found, { flow: found.recipe.wish.bpm.length ? 'own' : 'steady', saved: { id: found.id, name: found.name, gone: found.gone, over: false } });
    if (found.notes.length) message(found.notes.join('\n'), 'note');
  }
  async function openPlaylist(id) {
    const found = await ask('open_playlist', { id, each: remembered() });
    if (!found) return;
    const { name, left } = found;
    show(found, { flow: 'taken', saved: { id, name, gone: left.length, over: true }, notice: left.length ? { name, left, by_name: [] } : null });
  }
  async function openFile() {
    const path = await chooseFolder('Import a playlist file (.m3u, .m3u8)', view.folder, 'Open', true);
    if (!path) return;
    const found = await ask('open_list_file', { path, each: remembered() });
    if (!found) return;
    view.folder = folderOf(path);
    const { name, left, by_name } = found;
    show(found, { flow: 'taken', notice: left.length || by_name.length ? { name, left, by_name } : null }, name);
  }
  /** A list that was opened, as a new step: Undo goes back to the set before it. */
  function show(found, more, name = '') {
    const r = found.recipe;
    const typed = ['minutes', 'tracks', 'each'].filter((k) => r[k] !== null);
    view.name = name;
    view.picked.clear();
    asked++;
    clearTimeout(waiting);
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
      first: found.first ?? null,
      last: found.last ?? null,
      wish: r.wish.bpm.length ? r.wish : null,
      seed: r.seed,
      tries: r.tired.length ? [r.tired] : [],
      removed: r.removed,
      around: r.around ?? [],
      kept: r.locks,
      slots: found.slots,
      line: found.line ?? null,
      ...more,
    };
    commit();
    trouble.replaceChildren();
    drawAll();
    countUsable();
  }

  const others = (lists ?? []).filter((l) => !(saved ?? []).some((x) => x.id === l.id));
  const options = (label, from) => (from.length
    ? h('optgroup', { label }, from.map((l) => h('option', { value: l.id }, `${l.name} (${l.tracks})`))) : null);
  const opener = h('select', { 'aria-label': 'Open a saved set or a playlist', onchange: () => {
    const id = Number(opener.value);
    opener.value = '';
    if (id) (others.some((l) => l.id === id) ? openPlaylist : open)(id);
  } }, h('option', { value: '' }, 'Open...'), options('Saved sets', saved ?? []), options('Playlists', others));
  const top = h('div', { class: 'row' }, h('h1', { class: 'grow' }, 'Set builder'),
    lists?.length ? opener : null,
    h('button', { type: 'button', onclick: openFile }, 'Import playlist file...'),
    h('button', { type: 'button', onclick: () => {
      // What was picked for a set waits for the next one; Clear under Built around takes it off.
      const { around } = view.now;
      Object.assign(view, { now: { ...fresh(), around }, versions: [], at: -1, name: '', picked: new Set() });
      asked++;
      trouble.replaceChildren();
      drawAll();
      countUsable();
    } }, 'New set'));

  analysed = ({ row, ended }) => {
    if (box.isConnected && (ended || view.now.around.includes(row))) countUsable();
  };
  keys = (e) => {
    if (!box.isConnected) return;
    const does = setKey(e, {
      searching: Boolean(opened),
      selected: view.picked.size > 0,
      open: Boolean(document.querySelector('dialog[open], [role=menu], [data-midi].learning')),
    });
    if (!does) return;
    e.preventDefault();
    if (does === 'clear') clearPicks();
    else if (does === 'remove') removeTracks([...view.picked], '.grip');
    else {
      const { back } = opened;
      closeSearch();
      back.focus();
    }
  };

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
  if (view.wanted) {
    const id = view.wanted;
    view.wanted = null;
    await (others.some((l) => l.id === id) ? openPlaylist : open)(id);
  }
}
