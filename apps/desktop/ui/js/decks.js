// Two decks at the bottom of every screen. Rust plays; this shows where it is and passes on what is pressed.

import { analyse, analyseDialog, analysisOf, covers, watch } from './analyse.js';
import { ask, call, message, trackName } from './app.js';
import { colorOf, cuePads, drawCues, drawParts, flagOf } from './cues.js';
import { h, keyChip, minutes } from './dom.js';
import { control } from './knob.js';
import { bindable, learnLine, midiPanel, showMidi, startMidi } from './midi.js';
import { togglePanel } from './panel.js';
import { choose, onChoices, setBpm, transitionButton } from './transition.js';
import { detail, overview, setChoices } from './wave.js';

const NAMES = ['A', 'B'];
const LOOPS = [[0.25, '¼'], [0.5, '½'], [1, '1'], [2, '2'], [4, '4'], [8, '8'], [16, '16'], [32, '32']];
const box = document.getElementById('decks');
let folded = false;
let timer = null;
let last = null;
let loads = null;
let colored = true;

/** Set by a page with a list of tracks: gives the track that a controller's "load" button takes. */
export const hooks = { selectedTrack: null };

const percent = (v) => `${Math.round(v * 100)}%`;
const band = (v) => (v === 0 ? 'off' : String(Math.round(v * 100)));
/** Changes the page only where it is different: every change costs a layout, ten times a second. */
const say = (el, text) => el.textContent !== text && (el.textContent = text);
const mark = (el, name, value) => el.getAttribute(name) !== String(value) && el.setAttribute(name, value);
const press = (el, on) => mark(el, 'aria-pressed', Boolean(on));

function deck(name, index) {
  const d = { serial: 0, info: null, view: null, cues: null };
  const id = name.toLowerCase();
  const send = async (action, value) => take(await ask('deck', { deck: index, action, value }));
  /** A button that a controller can press too, when it has a name there. */
  const button = (label, title, target, onclick) => {
    const el = h('button', { type: 'button', title, 'aria-label': `${title}, deck ${name}`, onclick }, label);
    return target ? bindable(el, `${id}.${target}`, `${title}, deck ${name}`) : el;
  };
  const turn = (label, action, options) => {
    const full = `${label} of deck ${name}`;
    const c = control(full, { ...options, midi: `${id}.${action}` }, (v) => send(action, v));
    bindable(c.el, `${id}.${action}`, full);
    return c;
  };

  const title = h('span', { class: 'name' }, 'Empty');
  const time = h('span', { class: 'num dim' });
  const key = h('span', {});
  const canvas = h('canvas', { width: 900, height: 40 });
  const sections = h('canvas', { class: 'parts', height: 1 });
  const wave = h('div', { class: 'wave', role: 'slider', tabindex: '0', 'aria-label': `Position of deck ${name}`, 'aria-valuemin': 0 }, canvas);
  const zoomed = detail(index, {
    label: `deck ${name}`,
    get: (level, part) => call('deck_wave', { deck: index, serial: d.serial, level, part }).catch(() => null),
    locked: () => parts.disabled,
    shift: async (ms, taken) => {
      const view = await ask('deck', { deck: index, action: 'grid_shift', value: ms });
      if (view) taken();
      take(view);
      return Boolean(view);
    },
  });
  const pads = cuePads(name, { send, usable: () => !parts.disabled });
  const speed = h('b', { class: 'num' });
  const own = h('span', { class: 'num dim own' });
  const facts = h('span', { class: 'facts' }, speed, own);
  const beats = h('span', { class: 'beats', 'aria-hidden': 'true' }, [0, 1, 2, 3].map(() => h('i')));
  const play = button('Play', 'Play or pause', 'play', () => send(d.view?.playing ? 'pause' : 'play'));
  const cue = button('Cue', 'Stop at the first downbeat', 'cue', () => send('cue'));
  const sync = button('Sync', 'Follow the tempo and the beat of the other deck', 'sync', () => send('sync', !d.view?.synced));
  const lock = button('Key lock', 'Keep the key when the tempo changes', 'key_lock', () => send('key_lock', !d.view?.key_lock));
  const tempo = turn('Tempo', 'tempo', { shape: 'fader', min: -16, max: 16, step: 0.1, rest: 0, text: (v) => `${v > 0 ? '+' : ''}${v.toFixed(2)}%` });

  tempo.el.classList.add('tempo');

  const lengths = LOOPS.map(([n, label]) => button(label, `Loop of ${label} ${n > 1 ? 'beats' : 'beat'}`, `loop:${n}`, () => send('loop', n)));
  const [loopIn, loopOut] = [button('In', 'Loop starts here', 'loop_in', () => send('loop_in')), button('Out', 'Loop ends here', 'loop_out', () => send('loop_out'))];
  const loopOn = button('Loop', 'Loop on or off', 'loop_on', () => send('loop_on', !d.view?.loop?.on));
  const ofLoop = [
    button('/2', 'Half the loop', 'loop_halve', () => send('loop_halve')),
    button('x2', 'Twice the loop', 'loop_double', () => send('loop_double')),
    button('◀', 'Move the loop back by its length', 'loop_move:-1', () => send('loop_move', -1)),
    button('▶', 'Move the loop on by its length', 'loop_move:1', () => send('loop_move', 1)),
  ];

  const small = (label, words, action, value) => button(label, words, value === undefined ? action : `${action}:${value}`, () => send(action, value));
  const needGrid = [
    small('-10', 'Grid 10 ms earlier', 'grid_shift', -10), small('-1', 'Grid 1 ms earlier', 'grid_shift', -1),
    small('+1', 'Grid 1 ms later', 'grid_shift', 1), small('+10', 'Grid 10 ms later', 'grid_shift', 10),
    small('Beat 1 is here', 'The beat you hear now is the first of a bar', 'grid_here'),
    small('-.1', '0.1 BPM slower', 'grid_bpm', -0.1), small('-.01', '0.01 BPM slower', 'grid_bpm', -0.01),
    small('+.01', '0.01 BPM faster', 'grid_bpm', 0.01), small('+.1', '0.1 BPM faster', 'grid_bpm', 0.1),
    small('/2', 'Half the BPM', 'grid_halve'), small('x2', 'Twice the BPM', 'grid_double'),
  ];
  const tap = small('Tap', 'Tap the beat, at least 4 times', 'grid_tap');
  const undo = small('Undo', 'The grid as it was when the track was loaded', 'grid_undo');
  let loud = 0.5;
  const click = button('Click', 'A click on every beat', 'click', () => send('click', d.view?.click ? 0 : loud));
  const clickLevel = control(`Click level of deck ${name}`, { shape: 'fader', min: 0.05, max: 1, rest: 0.5, fromMin: true, text: percent }, (v) => {
    loud = v;
    if (d.view?.click) send('click', v);
  });
  const saved = h('span', { class: 'saved', role: 'status' });
  // The analysis of the loaded track: offered in plain sight without a grid, and again under Grid.
  const analyseButtons = (again) => [
    button(`Analyse${again}`, `Analyse this track${again.toLowerCase()}`, null, () => analyse({ ids: [d.info.track.id] })),
    button('With a BPM range...', `Analyse this track${again.toLowerCase()} with a BPM range`, null, async () => analyse(await analyseDialog([d.info.track.id]))),
  ];
  const [once, ranged] = analyseButtons('');
  const noGridSays = h('span', { role: 'status' });
  const noGrid = h('div', { class: 'row tight nogrid', hidden: true }, noGridSays, once, ranged);
  const againButtons = analyseButtons(' again');
  const againSays = h('span', { class: 'dim', role: 'status' });
  const gridRow = h('div', { class: 'gridrow', hidden: true },
    h('span', { class: 'set' }, h('i', {}, 'ms'), needGrid.slice(0, 4)), needGrid[4],
    h('span', { class: 'set' }, h('i', {}, 'BPM'), needGrid.slice(5, 9)), h('span', { class: 'set' }, needGrid.slice(9), tap),
    h('span', { class: 'set' }, click, clickLevel.el), undo, saved,
    h('span', { class: 'set', title: 'A grid you corrected by hand stays' }, againButtons, againSays));
  const gridFold = h('button', { type: 'button', class: 'fold', 'aria-expanded': 'false', title: 'Correct the beat grid by ear and eye', onclick: () => {
    gridRow.hidden = !gridRow.hidden;
    gridFold.setAttribute('aria-expanded', String(!gridRow.hidden));
  } }, 'Grid');

  const level3 = { min: 0, max: 2, rest: 1, text: band };
  const gain = turn('Gain', 'gain', level3);
  const knobs = ['Low', 'Mid', 'High'].map((l) => turn(l, l.toLowerCase(), { ...level3, kill: true }));
  const level = h('span', { class: 'level', 'aria-hidden': 'true' }, h('span'));
  const strip = h('fieldset', { class: 'strip', 'aria-label': `Channel ${name}`, disabled: true },
    h('div', { class: 'knobs' }, h('span', { class: 'badge' }, name), gain.el, knobs[2].el, knobs[1].el, knobs[0].el), level);
  const badge = bindable(h('span', { class: 'badge', title: 'Right-click: let a button of your controller load the selected track here' }, name), `${id}.load`, `Load the selected track on deck ${name}`);
  // The rows are inside a box of their own, because a disabled fieldset gets no right click.
  const parts = h('fieldset', { 'aria-label': `Controls of deck ${name}`, disabled: true }, h('div', { class: 'rows' }, pads.el,
    h('div', { class: 'line' }, facts, beats, tempo.el),
    h('div', { class: 'line buttons' }, cue, play, sync, lock,
      button('-4', 'Four beats back', 'jump:-4', () => send('jump', -4)),
      button('+4', 'Four beats on', 'jump:4', () => send('jump', 4))),
    h('div', { class: 'line buttons lengths' }, lengths),
    h('div', { class: 'line buttons' }, loopIn, loopOut, loopOn, ofLoop, gridFold),
    gridRow));
  // The zoom works also while a preview has the deck.
  const el = h('section', { class: 'deck rows', 'aria-label': `Deck ${name}` },
    h('div', { class: 'line' }, badge, title, key, time), h('div', {}, sections, wave), noGrid, zoomed.el, parts);

  const seek = (seconds) => {
    if (d.info && !parts.disabled) send('seek', Math.max(0, Math.min(d.info.seconds, seconds)));
  };
  wave.addEventListener('click', (e) => {
    const area = canvas.getBoundingClientRect();
    seek((e.clientX - area.left) / area.width * (d.info?.seconds ?? 0));
  });
  // The wheel does nothing here; it belongs to the zoomed waveform.
  wave.addEventListener('wheel', (e) => e.preventDefault(), { passive: false });
  wave.addEventListener('keydown', (e) => {
    if (!d.info || parts.disabled) return;
    const steps = { ArrowLeft: -4, ArrowRight: 4, PageDown: -32, PageUp: 32 }[e.key];
    if (steps) {
      if (d.view.bpm) send('jump', steps);
      else seek(d.view.seconds + steps / 2);
    } else if (e.key === 'Home') seek(d.view.first_beat ?? 0);
    else if (e.key === 'End') seek(d.info.seconds - 10);
    else return;
    e.preventDefault();
  });

  /** The waveform once, so that later only the position is drawn. */
  let base = { key: '', canvas: document.createElement('canvas') };
  let drawn = '';
  function draw() {
    const c = canvas.getContext('2d');
    const width = Math.round((wave.clientWidth || 600) * devicePixelRatio);
    const height = Math.round((wave.clientHeight || 40) * devicePixelRatio);
    if (!d.info) {
      if (drawn) c.clearRect(0, 0, width, height);
      drawn = '';
      return;
    }
    const { seconds } = d.info;
    const { bpm, first_beat: first, loop } = d.view;
    const x = (t) => t / seconds * width;
    const played = Math.round(x(d.view.heard));
    const key = [d.serial, width, height, colored, bpm, first, d.cues?.revision].join();
    const picture = [key, played, loop?.start, loop?.end, loop?.on].join();
    if (picture === drawn) return;
    drawn = picture;
    if (key !== base.key) {
      Object.assign(base.canvas, { width, height });
      overview(base.canvas, d.info.wave, colored);
      base.key = key;
      if (bpm) {
        const b = base.canvas.getContext('2d');
        let every = 16 * 60 / bpm;
        while (every / seconds * width < 7) every *= 2;
        b.fillStyle = '#e8eaef';
        for (let t = first; t < seconds; t += every) b.fillRect(t / seconds * width, 0, 1, 5);
      }
      if (d.cues) {
        drawCues(base.canvas.getContext('2d'), d.cues.cues, seconds, width, height, Math.max(1, Math.round(devicePixelRatio)));
        sections.width = width;
        drawParts(sections, d.cues.sections, seconds);
      }
    }
    if (canvas.width !== width || canvas.height !== height) Object.assign(canvas, { width, height });
    c.clearRect(0, 0, width, height);
    c.drawImage(base.canvas, 0, 0);
    c.fillStyle = 'rgb(15 17 21 / 0.6)';
    c.fillRect(0, 0, played, height);
    if (loop) {
      c.fillStyle = loop.on ? 'rgb(255 176 32 / 0.6)' : 'rgb(164 173 189 / 0.4)';
      c.fillRect(x(loop.start), 0, Math.max(3, x(loop.end - loop.start)), height);
    }
    c.fillStyle = '#ff5a4d';
    c.fillRect(played - 1, 0, 2, height);
  }

  let asked = 0;
  /** Asked for only when Rust says that they are other ones. */
  async function loadCues(revision) {
    asked = revision;
    const cues = revision ? await ask('deck_cues', { deck: index }) : null;
    if (asked !== revision) return;
    d.cues = cues ?? null;
    pads.show(d.cues?.cues ?? []);
    zoomed.cues((d.cues?.cues ?? []).map((c) => ({ at: c.at, color: colorOf(c), flag: flagOf(c) })));
    const note = d.cues?.note;
    mark(sections, 'title', note ? `Parts of the track: ${note}` : 'Parts of the track: green is the beat, violet a break, grey the intro and the outro');
    if (d.view) draw();
  }

  async function load(serial) {
    d.serial = serial;
    const info = serial ? await ask('deck_info', { deck: index }) : null;
    if (d.serial !== serial) return;
    d.info = info ?? null;
    base.key = drawn = '';
    named();
    zoomed.load(d.info);
    show(d.view, last?.mix?.running);
  }

  function named() {
    title.textContent = d.info ? (d.info.track ? trackName(d.info.track) : 'A track that is left out of the library') : 'Empty';
    title.title = title.textContent + (d.info ? `\n${Math.round(d.info.bytes / 1e6)} MB in memory.` : '') + (d.info?.cut ? `\nOnly the first ${Math.floor(d.info.seconds / 60)} minutes of this long track are loaded.` : '');
    key.replaceChildren(...(d.info ? [keyChip(d.info.track?.key, d.info.track?.key_source, d.info.track?.guess)] : []));
  }

  /** The row of the library for the loaded track; only when it is still the same load. */
  const track = () => (d.info && d.info.serial === d.view?.serial ? d.info.track : null);
  /** The serial whose analysis ended and left it without a grid. */
  let failed = 0;
  function drawAnalysis() {
    const loaded = track();
    const state = loaded ? analysisOf(loaded.id, loaded.bpm !== null) : null;
    if (state) failed = 0;
    const gave = !state && failed === d.serial;
    noGrid.hidden = !loaded || Boolean(d.view.bpm) || d.mixing;
    const doing = state === 'running' ? 'Analysing...' : state ? 'Waiting for the analysis...' : '';
    say(noGridSays, doing || (gave ? 'The analysis found no beat grid. Try a BPM range, or Tap under Grid.' : 'No beat grid yet.'));
    once.hidden = gave;
    [once, ranged, ...againButtons].forEach((b) => (b.disabled = !loaded || Boolean(state)));
    say(againSays, doing);
  }

  /** An analysis changes the key, BPM and name of a loaded track; grid and cues come with the player. */
  watch(async ({ row, ended, cancelled }) => {
    const loaded = track();
    if (!loaded) return;
    const { serial } = d;
    const mine = ended?.some((r) => r.done.has(loaded.id) || covers(r, loaded.id, loaded.bpm !== null));
    if (mine || row === loaded.id) {
      const info = await ask('deck_info', { deck: index });
      if (info?.serial !== serial || d.serial !== serial) return;
      d.info.track = info.track;
      named();
    }
    // First the new grid, so that a track that has one is never said to have none.
    if (mine && !cancelled) {
      await poll();
      failed = serial;
    }
    drawAnalysis();
  });

  function show(view, mixing) {
    d.view = view;
    d.mixing = Boolean(mixing);
    if (view.serial !== d.serial) load(view.serial);
    if (view.cues !== asked) loadCues(view.cues);
    const info = d.info;
    parts.disabled = strip.disabled = !info || Boolean(mixing);
    say(play, view.playing ? 'Pause' : 'Play');
    play.classList.toggle('primary', !view.playing && !parts.disabled);
    press(sync, view.synced);
    press(lock, view.key_lock);
    tempo.set((view.tempo - 1) * 100);
    gain.set(view.gain);
    knobs.forEach((k, i) => k.set(view.eq[i]));
    level.firstChild.style.transform = `scaleY(${Math.min(1, view.level).toFixed(2)})`;

    LOOPS.forEach(([n], i) => press(lengths[i], view.loop?.on && Math.abs(view.loop.beats - n) < 1e-6));
    press(loopIn, view.loop_in !== null);
    press(loopOn, view.loop?.on);
    [loopOn, ...ofLoop].forEach((b) => (b.disabled = !view.loop));
    lengths.forEach((b) => (b.disabled = !view.bpm));
    needGrid.forEach((b) => (b.disabled = !view.bpm));
    undo.disabled = !view.grid_changed;
    click.disabled = !view.bpm;
    press(click, view.click > 0);
    say(tap, view.taps ? `Tap ${view.taps}` : 'Tap');
    say(saved, !view.grid_saved ? 'Not saved yet' : view.grid_changed ? 'Saved' : '');
    gridFold.classList.toggle('warn', !view.grid_saved);

    say(time, info ? `${minutes(Math.floor(view.heard))} / ${minutes(Math.floor(info.seconds))}${info.cut ? ' (cut)' : ''}` : '');
    mark(wave, 'aria-valuemax', Math.round(info?.seconds ?? 0));
    mark(wave, 'aria-valuenow', Math.round(view.heard));
    mark(wave, 'aria-valuetext', time.textContent);
    const beat = view.bpm ? Math.floor((view.heard - view.first_beat) * view.bpm / 60 + 0.01) : -1;
    [...beats.children].forEach((dot, i) => dot.classList.toggle('on', beat >= 0 && beat % 4 === i));
    mark(beats, 'title', beat >= 0 ? `Bar ${Math.floor(beat / 4) + 1}, beat ${beat % 4 + 1}` : '');
    say(speed, !info ? '' : view.bpm ? `${(view.bpm * view.tempo).toFixed(1)} BPM` : 'No beat grid');
    speed.classList.toggle('warn', !view.bpm);
    say(own, info && view.bpm ? `track ${view.bpm.toFixed(2)}` : '');
    zoomed.show(view);
    drawAnalysis();
    draw();
  }

  return Object.assign(d, { el, strip, show, wait: () => (title.textContent = 'Loading...'), title });
}

const decks = NAMES.map((name, i) => deck(name, i));
const fold = h('button', { type: 'button', class: 'plain', 'aria-expanded': 'false', 'aria-controls': 'decks-body', onclick: () => setFolded(!folded) });
const status = h('span', { class: 'status', role: 'status' });
const step = (label, title, by) => h('button', { type: 'button', title, 'aria-label': title, hidden: true, onclick: async () => take(await ask('mix_step', { by })) }, label);
const [previous, again, next] = [step('Previous', 'Previous transition', -1), step('Again', 'This transition again, with the settings of now', 0), step('Next', 'Next transition', 1)];
const stop = h('button', { type: 'button', disabled: true, onclick: async () => take(await ask('player_stop')) }, 'Stop');
/** Off: the decks go on as they are and are free for the hand. On: goes on from the track that plays. */
const auto = h('button', { type: 'button', 'aria-pressed': 'false', disabled: true, onclick: () => (last?.mix?.running ? leave() : goOn()) }, 'Automix');
const mixer = (key) => async (v) => take(await ask('mixer', { [key]: v }));
const crossfader = control('Crossfader', { shape: 'fader', min: 0, max: 1, rest: 0.5, midi: 'crossfader', text: (v) => (Math.abs(v - 0.5) < 0.005 ? 'middle' : v < 0.5 ? `A ${percent(1 - v)}` : `B ${percent(v)}`) }, mixer('crossfader'));
const master = control('Volume', { min: 0, max: 1, rest: 0.8, fromMin: true, midi: 'volume', text: percent }, mixer('master'));
bindable(crossfader.el, 'crossfader', 'Crossfader');
bindable(master.el, 'volume', 'Volume');
const cross = h('fieldset', { class: 'cross', 'aria-label': 'Crossfader' }, h('div', {}, crossfader.el));

const CURVES = [[0, 'Smooth: quieter in the middle'], [0.25, 'Fuller'], [0.5, 'Both at full volume in the middle'], [0.95, 'Cut: full almost to the end']];
const curves = h('select', { 'aria-label': 'Crossfader curve', title: 'Crossfader curve: how fast the other track gets quieter. Automix uses it too.', onchange: () => choose({ curve: Number(curves.value) }) },
  CURVES.map(([value, text]) => h('option', { value }, text)));
cross.append(h('label', { class: 'field' }, 'Curve', curves));
onChoices((c) => (curves.value = String(CURVES.reduce((a, b) => (Math.abs(b[0] - c.curve) < Math.abs(a[0] - c.curve) ? b : a))[0])));

const looks = h('button', { type: 'button', 'aria-expanded': 'false', title: 'Colours and zoom of the waveforms', onclick: () => {
  const radio = (label, value) => h('label', { class: 'check' }, h('input', { type: 'radio', name: 'bands', checked: colored === value, onchange: () => choose({ bands: value }) }), label);
  const linked = h('input', { type: 'checkbox', onchange: () => choose({ linked: linked.checked }) });
  const off = onChoices((c) => (linked.checked = c.linked));
  togglePanel(looks, 'Waveforms', h('div', { class: 'looks' },
    radio('3 bands: low blue, mid orange, high white', true), radio('One colour', false),
    h('label', { class: 'check' }, linked, 'Zoom both decks together'),
    h('p', { class: 'hint' }, 'Wheel or + and - zoom, Shift and wheel or dragging moves along, a double-click shows 8 beats, Alt and dragging moves the beat grid.')), off);
} }, 'Waveforms');
const midi = h('button', { type: 'button', 'aria-expanded': 'false', title: 'Controllers and what they move', onclick: () => midiPanel(midi) }, 'MIDI');

const body = h('div', { id: 'decks-body', class: 'decks-body' },
  decks[0].el, h('div', { class: 'middle' }, h('div', { class: 'strips' }, decks[0].strip, master.el, decks[1].strip), cross), decks[1].el);
box.append(h('div', { class: 'decks-head' }, h('h2', {}, 'Mixer'), fold, status, auto, previous, again, next, stop, transitionButton(), looks, midi), learnLine, body);

function setFolded(yes) {
  folded = yes;
  body.hidden = yes;
  fold.textContent = yes ? 'Show' : 'Hide';
  fold.title = yes ? 'Show the mixer' : 'Hide the mixer';
  fold.setAttribute('aria-expanded', String(!yes));
}
setFolded(folded);

let swap = true;
/** Something played at the last answer: the next one, with where everything stopped, comes soon. */
let played = false;
function mixText(mix) {
  const left = mix.skipped.length ? ` Left out: ${mix.skipped.map((s) => s.place).join(', ')}.` : '';
  if (!mix.running) return mix.note ? `The mix preview ended: ${mix.note}` : `The mix preview has ended.${left}`;
  if (mix.loading) return `Loading tracks ${mix.from + 1} and ${mix.to + 1}...${left}`;
  const long = `${mix.seconds.toFixed(1)} s`;
  const how = mix.beats ? `${mix.beats} beats (${long})${swap ? ', bass swap' : ''}${mix.note ? `, ${mix.note}` : ''}` : `plain crossfade of ${long}, ${mix.note}`;
  const now = { before: 'coming up', overlap: 'mixing now', after: 'done' }[mix.phase];
  return `Track ${mix.from + 1} into ${mix.to + 1} of ${mix.total}, ${now}: ${mix.used}; ${how}.${left}`;
}

/** Shows what Rust says; every answer of the player comes through here. */
function take(view) {
  if (!view) return;
  last = view;
  if (view.problem) message(view.problem);
  const mixing = Boolean(view.mix?.running);
  view.decks.forEach((v, i) => decks[i].show(v, mixing));
  crossfader.set(view.crossfader);
  master.set(view.master);
  cross.disabled = mixing;
  const playing = mixing || view.decks.some((d) => d.playing);
  const loaded = view.decks.some((d) => d.serial);
  stop.disabled = !playing;
  auto.setAttribute('aria-pressed', String(mixing));
  auto.disabled = !mixing && !list();
  auto.title = mixing ? 'Turn automix off: the music plays on and the decks are yours' : auto.disabled ? 'Open a set or a playlist first' : 'Turn automix on: goes on from the track that plays, else from the first one';
  previous.hidden = again.hidden = next.hidden = !mixing;
  previous.disabled = !mixing || view.mix.from === 0;
  next.disabled = !mixing || view.mix.to >= view.mix.total - 1;
  const text = view.mix ? mixText(view.mix) : loaded ? '' : 'Press A or B at a track to load it on a deck.';
  if (status.textContent !== text) status.textContent = status.title = text;
  const fast = view.decks.find((d) => d.playing && d.bpm) ?? view.decks.find((d) => d.bpm);
  setBpm(fast ? fast.bpm * fast.tempo : null);
  showMidi(view.midi);
  if (loads) view.midi.loads.forEach((n, i) => n !== loads[i] && loadSelected(i));
  loads = view.midi.loads;
  clearTimeout(timer);
  // Also when nothing plays: Rust gives the sound device back only when it is asked now and then, and a
  // controller may be plugged in.
  const wait = (playing || played) && !document.hidden ? 100 : view.midi.ports || view.midi.learning ? 200 : loaded ? 1000 : 2000;
  played = playing;
  timer = setTimeout(poll, wait);
}

async function poll() {
  try {
    take(await call('player'));
  } catch (error) {
    message(String(error));
  }
}

function loadSelected(index) {
  const track = hooks.selectedTrack?.();
  if (track) loadDeck(index, track);
  else message('Select a track in the Library first.');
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

/** Plays how the tracks go into each other, from the one at `from` on. `times`: gives how long the set plays them. */
async function preview(ids, from, whole, times) {
  used = { ids: [...ids], times };
  setFolded(false);
  take(await ask('mix_start', { ids, from, whole, ...times?.() }));
}

/** The list automix goes through: the last one played, else the last one shown. */
let used = null;
let shown = null;
const list = () => [used, shown].find((l) => l?.ids.length > 1);

async function leave() {
  take(await ask('mix_leave'));
}

async function goOn() {
  const on = last.decks.map((d, i) => (d.playing ? i : -1)).filter((i) => i >= 0)
    // With both playing, the one the crossfader is at.
    .sort((a, b) => Math.abs(a - last.crossfader) - Math.abs(b - last.crossfader))[0];
  const id = decks[on]?.info?.track?.id;
  const { ids, times } = [used, shown].find((l) => l?.ids.length > 1 && l.ids.includes(id)) ?? list();
  if (id === undefined) return void preview(ids, 0, true, times);
  // A track from elsewhere goes into the first one of the list.
  const all = ids.includes(id) ? ids : [id, ...ids];
  take(await ask('mix_start', { ids: all, from: all.indexOf(id), whole: true, on, ...times?.() }));
}

export function mixButtons(ids, times) {
  if (ids.length > 1) shown = { ids: [...ids], times };
  const whole = h('input', { type: 'checkbox' });
  return h('span', { class: 'row tight' },
    h('button', { type: 'button', disabled: ids.length < 2, title: 'Hear the transitions from the first to the last', onclick: () => preview(ids, 0, whole.checked, times) }, 'Preview mix'),
    h('label', { class: 'check', title: 'Plays every track to its last main part, whatever time the set gives it. The outro is left out, and the next track comes in where its beat starts. Without this: only 16 beats before and after each transition, at the times of the set.' }, whole, 'tracks in full'),
    transitionButton());
}

export const mixFrom = (ids, from, name, times) => h('button', {
  type: 'button',
  class: 'plain',
  disabled: from >= ids.length - 1,
  title: 'Hear the transition into the next track',
  'aria-label': `Hear the transition from ${name} into the next track`,
  onclick: () => preview(ids, from, false, times),
}, 'Mix');

startMidi(take);
onChoices((c) => {
  swap = c.bass_swap;
  if (colored !== c.bands) {
    colored = c.bands;
    if (last) take(last);
  }
  setChoices({ bands: c.bands, linked: c.linked });
});
choose({});
poll();
