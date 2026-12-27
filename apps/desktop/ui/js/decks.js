// Two decks at the bottom of every screen. Rust plays; this shows where it is and passes on what is pressed.

import { ask, call, message, trackName } from './app.js';
import { h, keyChip, minutes } from './dom.js';

const NAMES = ['A', 'B'];
const box = document.getElementById('decks');
let folded = false;
let timer = null;
let last = null;

/** A slider that sends its newest value, one call at a time. Double-click puts it back. */
function slider(label, { min, max, step, rest, text }, send) {
  let waiting = null;
  let busy = false;
  const value = h('span', { class: 'num' });
  const input = h('input', { type: 'range', min, max, step, 'aria-label': label, title: `${label}. Double-click puts it back.` });
  const show = () => {
    value.textContent = text(Number(input.value));
    input.setAttribute('aria-valuetext', value.textContent);
  };
  const push = async () => {
    waiting = Number(input.value);
    show();
    if (busy) return;
    busy = true;
    while (waiting !== null) {
      const next = waiting;
      waiting = null;
      await send(next);
    }
    busy = false;
  };
  input.addEventListener('input', push);
  input.addEventListener('dblclick', () => {
    if (input.disabled) return;
    input.value = rest;
    push();
  });
  const set = (v) => {
    // Not while the user is moving it.
    if (busy) return;
    input.value = v;
    show();
  };
  set(rest);
  return { el: h('label', { class: 'slide' }, h('span', {}, label.replace(/ of deck .*/, '')), input, value), set };
}

const percent = (v) => `${Math.round(v * 100)}%`;
const band = (v) => (v === 0 ? 'off' : String(Math.round(v * 100)));

function deck(name, index) {
  const d = { serial: 0, info: null, view: null, wave: null };
  const send = async (action, value) => take(await ask('deck', { deck: index, action, value }));
  const button = (label, title, onclick) => h('button', { type: 'button', title, onclick }, label);
  const knob = (label, action, options) => slider(`${label} of deck ${name}`, options, (v) => send(action, v));

  const title = h('span', { class: 'name' }, 'Empty');
  const time = h('span', { class: 'num dim' });
  const canvas = h('canvas', { width: 600, height: 40 });
  const wave = h('div', { class: 'wave', role: 'slider', tabindex: '0', 'aria-label': `Position of deck ${name}`, 'aria-valuemin': 0 }, canvas);
  const facts = h('span', { class: 'facts' });
  const beats = h('span', { class: 'beats', 'aria-hidden': 'true' }, [0, 1, 2, 3].map(() => h('i')));
  const level = h('span', { class: 'level', 'aria-hidden': 'true' }, h('span'));
  const play = button('Play', 'Play or pause', () => send(d.view?.playing ? 'pause' : 'play'));
  const cue = button('Cue', 'Stop at the first downbeat', () => send('cue'));
  const sync = button('Sync', 'Follow the tempo and the beat of the other deck', () => send('sync', !d.view?.synced));
  const lock = button('Key lock', 'Keep the key when the tempo changes', () => send('key_lock', !d.view?.key_lock));
  const tempo = knob('Tempo', 'tempo', { min: -16, max: 16, step: 0.1, rest: 0, text: (v) => `${v > 0 ? '+' : ''}${v.toFixed(1)}%` });
  const level3 = { min: 0, max: 2, step: 0.05, rest: 1, text: band };
  const knobs = [knob('Low', 'low', level3), knob('Mid', 'mid', level3), knob('High', 'high', level3)];
  const gain = knob('Gain', 'gain', level3);
  const parts = h('fieldset', { class: 'deck', 'aria-label': `Deck ${name}`, disabled: true },
    h('div', { class: 'line' }, h('span', { class: 'badge' }, name), title, time),
    wave,
    h('div', { class: 'line' }, facts, beats, level),
    h('div', { class: 'line buttons' }, cue, play, sync, lock,
      button('-4', 'Four beats back', () => send('jump', -4)),
      button('+4', 'Four beats on', () => send('jump', 4))),
    h('div', { class: 'slides' }, [tempo, gain, ...knobs].map((k) => k.el)));

  const seek = (seconds) => {
    if (d.info && !parts.disabled) send('seek', Math.max(0, Math.min(d.info.seconds, seconds)));
  };
  wave.addEventListener('click', (e) => {
    const area = canvas.getBoundingClientRect();
    seek((e.clientX - area.left) / area.width * (d.info?.seconds ?? 0));
  });
  wave.addEventListener('keydown', (e) => {
    if (!d.info || parts.disabled) return;
    const steps = { ArrowLeft: -4, ArrowRight: 4, PageDown: -32, PageUp: 32 }[e.key];
    if (steps) {
      if (d.info.bpm) send('jump', steps);
      else seek(d.view.seconds + steps / 2);
    } else if (e.key === 'Home') seek(d.info.first_beat ?? 0);
    else if (e.key === 'End') seek(d.info.seconds - 10);
    else return;
    e.preventDefault();
  });

  /** The waveform once, so that later only the position is drawn. */
  function paint() {
    const { wave: columns, seconds, bpm, first_beat: first } = d.info;
    const [width, height] = [canvas.width, canvas.height];
    d.wave = h('canvas', { width, height });
    const c = d.wave.getContext('2d');
    columns.forEach(([peak, bass], i) => {
      const x = i * width / columns.length;
      const tall = peak / 255 * (height - 6);
      c.fillStyle = '#8b95a7';
      c.fillRect(x, 6 + (height - 6 - tall) / 2, Math.max(1, width / columns.length), tall);
      const low = Math.min(tall, bass / 255 * (height - 6));
      c.fillStyle = '#ffb020';
      c.fillRect(x, 6 + (height - 6 - low) / 2, Math.max(1, width / columns.length), low);
    });
    if (!bpm) return;
    let every = 16 * 60 / bpm;
    while (every / seconds * width < 7) every *= 2;
    c.fillStyle = '#e8eaef';
    for (let t = first; t < seconds; t += every) c.fillRect(t / seconds * width, 0, 1, 5);
  }

  function draw() {
    const c = canvas.getContext('2d');
    c.clearRect(0, 0, canvas.width, canvas.height);
    if (!d.wave) return;
    const x = d.view.seconds / d.info.seconds * canvas.width;
    c.drawImage(d.wave, 0, 0);
    c.fillStyle = 'rgb(15 17 21 / 0.6)';
    c.fillRect(0, 0, x, canvas.height);
    c.fillStyle = '#ffffff';
    c.fillRect(Math.round(x) - 1, 0, 2, canvas.height);
  }

  async function load(serial) {
    d.serial = serial;
    const info = serial ? await ask('deck_info', { deck: index }) : null;
    if (d.serial !== serial) return;
    d.info = info ?? null;
    d.wave = null;
    if (d.info) paint();
    title.textContent = d.info ? (d.info.track ? trackName(d.info.track) : 'A track that is left out of the library') : 'Empty';
    title.title = title.textContent + (d.info ? `\n${Math.round(d.info.bytes / 1e6)} MB in memory.` : '') + (d.info?.cut ? `\nOnly the first ${Math.floor(d.info.seconds / 60)} minutes of this long track are loaded.` : '');
    show(d.view, last?.mix?.running);
  }

  function show(view, mixing) {
    d.view = view;
    if (view.serial !== d.serial) load(view.serial);
    parts.disabled = !d.info || mixing;
    play.textContent = view.playing ? 'Pause' : 'Play';
    play.classList.toggle('primary', !view.playing && !parts.disabled);
    sync.setAttribute('aria-pressed', String(view.synced));
    lock.setAttribute('aria-pressed', String(view.key_lock));
    tempo.set((view.tempo - 1) * 100);
    gain.set(view.gain);
    knobs.forEach((k, i) => k.set(view.eq[i]));
    level.firstChild.style.width = `${Math.min(1, view.level) * 100}%`;
    const info = d.info;
    time.textContent = info ? `${minutes(Math.floor(view.seconds))} / ${minutes(Math.floor(info.seconds))}${info.cut ? ' (cut)' : ''}` : '';
    wave.setAttribute('aria-valuemax', Math.round(info?.seconds ?? 0));
    wave.setAttribute('aria-valuenow', Math.round(view.seconds));
    wave.setAttribute('aria-valuetext', time.textContent);
    const beat = info?.bpm ? Math.floor((view.seconds - info.first_beat) * info.bpm / 60 + 0.01) : -1;
    [...beats.children].forEach((dot, i) => dot.classList.toggle('on', beat >= 0 && beat % 4 === i));
    beats.title = beat >= 0 ? `Bar ${Math.floor(beat / 4) + 1}, beat ${beat % 4 + 1}` : '';
    if (info) {
      facts.replaceChildren(
        ...(info.bpm
          ? [h('b', { class: 'num' }, `${(info.bpm * view.tempo).toFixed(1)} BPM`), h('span', { class: 'num dim' }, `track ${info.bpm.toFixed(1)}`)]
          : [h('span', { class: 'warn' }, 'No beat grid')]),
        keyChip(info.track?.key, info.track?.key_source, info.track?.guess));
    } else facts.replaceChildren();
    draw();
  }

  return Object.assign(d, { el: parts, show, wait: () => (title.textContent = 'Loading...'), title });
}

const decks = NAMES.map((name, i) => deck(name, i));
const fold = h('button', { type: 'button', class: 'plain', 'aria-expanded': 'false', 'aria-controls': 'decks-body', onclick: () => setFolded(!folded) });
const status = h('span', { class: 'status', role: 'status' });
const step = (label, by) => h('button', { type: 'button', hidden: true, onclick: async () => take(await ask('mix_step', { by })) }, label);
const [previous, next] = [step('Previous transition', -1), step('Next transition', 1)];
const stop = h('button', { type: 'button', disabled: true, onclick: async () => take(await ask('player_stop')) }, 'Stop');
const mixer = (key) => async (v) => take(await ask('mixer', { [key]: v }));
const crossfader = slider('Crossfader', { min: 0, max: 1, step: 0.01, rest: 0.5, text: (v) => (v === 0.5 ? 'middle' : v < 0.5 ? `A ${percent(1 - v)}` : `B ${percent(v)}`) }, mixer('crossfader'));
const master = slider('Volume', { min: 0, max: 1, step: 0.01, rest: 0.8, text: percent }, mixer('master'));
const cross = h('fieldset', { class: 'cross', 'aria-label': 'Crossfader' }, crossfader.el);
const body = h('div', { id: 'decks-body', class: 'decks-body' },
  decks[0].el, h('div', { class: 'middle' }, cross, master.el), decks[1].el);
box.append(h('div', { class: 'decks-head' }, h('h2', {}, 'Mixer'), fold, status, previous, next, stop), body);

function setFolded(yes) {
  folded = yes;
  body.hidden = yes;
  fold.textContent = yes ? 'Show mixer' : 'Hide mixer';
  fold.setAttribute('aria-expanded', String(!yes));
}
setFolded(folded);

function mixText(mix) {
  const left = mix.skipped.length ? ` Left out: ${mix.skipped.map((s) => s.place).join(', ')}.` : '';
  if (!mix.running) return mix.note ? `The mix preview ended: ${mix.note}` : `The mix preview has ended.${left}`;
  if (mix.loading) return `Loading tracks ${mix.from + 1} and ${mix.to + 1}...${left}`;
  const how = mix.beats ? `${mix.beats} beats, bass swap in the middle` : `plain crossfade, ${mix.note}`;
  const now = { before: 'coming up', overlap: 'mixing now', after: 'done' }[mix.phase];
  return `Track ${mix.from + 1} into ${mix.to + 1} of ${mix.total}, ${now}: ${how}.${left}`;
}

/** Shows what Rust says; every answer of the player comes through here. */
function take(view) {
  if (!view) return;
  last = view;
  if (view.problem) message(view.problem);
  const mixing = Boolean(view.mix?.running);
  view.decks.forEach((v, i) => decks[i].show(v, mixing));
  crossfader.set(view.crossfader);
  cross.disabled = mixing;
  const playing = mixing || view.decks.some((d) => d.playing);
  const loaded = view.decks.some((d) => d.serial);
  stop.disabled = !playing;
  previous.hidden = next.hidden = !mixing;
  previous.disabled = !mixing || view.mix.from === 0;
  next.disabled = !mixing || view.mix.to >= view.mix.total - 1;
  const text = view.mix ? mixText(view.mix) : loaded ? '' : 'Press A or B at a track to load it on a deck.';
  if (status.textContent !== text) status.textContent = status.title = text;
  clearTimeout(timer);
  // Also when nothing plays: Rust gives the sound device back only when it is asked now and then.
  if (loaded || mixing) timer = setTimeout(poll, playing && !document.hidden ? 100 : 1000);
}

async function poll() {
  try {
    take(await call('player'));
  } catch (error) {
    message(String(error));
  }
}

export async function loadDeck(index, track) {
  setFolded(false);
  decks[index].wait();
  const view = await ask('deck_load', { deck: index, id: track.id });
  if (view) take(view);
  // The old track is still there.
  else decks[index].title.textContent = decks[index].info?.track ? trackName(decks[index].info.track) : 'Empty';
}

/** "A" and "B" for the row of a track. */
export function deckButtons(track, tabindex = null) {
  return h('span', { class: 'row tight ab' }, NAMES.map((name, i) => h('button', {
    type: 'button',
    class: 'plain',
    tabindex,
    title: `Load on deck ${name}`,
    'aria-label': `Load on deck ${name}: ${trackName(track)}`,
    onclick: (e) => {
      e.stopPropagation();
      loadDeck(i, track);
    },
  }, name)));
}

/** Plays how the tracks go into each other, from the one at `from` on. */
async function preview(ids, from, whole) {
  setFolded(false);
  take(await ask('mix_start', { ids, from, whole }));
}

export function mixButtons(ids) {
  const whole = h('input', { type: 'checkbox' });
  return h('span', { class: 'row tight' },
    h('button', { type: 'button', disabled: ids.length < 2, title: 'Hear the transitions from the first to the last', onclick: () => preview(ids, 0, whole.checked) }, 'Preview mix'),
    h('label', { class: 'check', title: 'Otherwise only 16 beats before and after each transition' }, whole, 'tracks in full'));
}

export const mixFrom = (ids, from, name) => h('button', {
  type: 'button',
  class: 'plain',
  disabled: from >= ids.length - 1,
  title: 'Hear the transition into the next track',
  'aria-label': `Hear the transition from ${name} into the next track`,
  onclick: () => preview(ids, from, false),
}, 'Mix');

poll();
