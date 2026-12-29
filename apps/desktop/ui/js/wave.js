// Draws waveforms: the whole track, and a part of it at any zoom that moves along while the track plays.
// Everything above `overview` is plain arithmetic, see ui-tests/wave.test.mjs.

import { drawBands, h } from './dom.js';
import { notches } from './knob.js';
import { bandHeights, drawOrder, WAVE_COLORS } from './wavecolors.js';

const BANDS = [WAVE_COLORS.low, WAVE_COLORS.mid, WAVE_COLORS.high];
const ONE = '#9aa6ba';
/** Columns in one answer of `deck_wave`, and how many levels there are. A column of level n is 4^n frames. */
export const PART = 2048;
export const LEVELS = 8;

/** One answer: 7 bytes a column, both ends as 16 bits and the three bands. */
export function unpack(hex) {
  const n = Math.floor(hex.length / 14);
  const part = { count: n, lo: new Int16Array(n), hi: new Int16Array(n), bands: new Uint8Array(3 * n) };
  // '0' to '9' are 48 to 57, 'a' to 'f' are 97 to 102.
  const digit = (i) => {
    const c = hex.charCodeAt(i);
    return c > 57 ? c - 87 : c - 48;
  };
  const byte = (i) => digit(2 * i) << 4 | digit(2 * i + 1);
  for (let i = 0; i < n; i++) {
    const at = 7 * i;
    part.lo[i] = byte(at) | byte(at + 1) << 8;
    part.hi[i] = byte(at + 2) | byte(at + 3) << 8;
    for (let b = 0; b < 3; b++) part.bands[3 * i + b] = byte(at + 4 + b);
  }
  return part;
}

/** The coarsest level that still has a column for every pixel of `f` frames. */
export const levelFor = (f) => Math.max(0, Math.min(LEVELS - 1, Math.floor(Math.log2(Math.max(f, 1)) / 2 + 1e-9)));

/**
 * What `n` pixels from pixel `k0` on show, when pixel k is the frames from k*f to (k+1)*f.
 * `lo` and `hi` are -1 to 1; an empty pixel has lo > hi. `part(level, i)` gives a part, or nothing yet.
 */
export function shape(k0, n, f, part) {
  const out = { lo: new Float32Array(n).fill(1), hi: new Float32Array(n).fill(-1), bands: new Uint8Array(3 * n), missing: false };
  const best = levelFor(f);
  const last = [];
  const get = (level, i) => {
    if (last[level]?.[0] !== i) last[level] = [i, part(level, i)];
    return last[level][1];
  };
  // The column that holds this one, from the finest level that is here.
  const column = (level, i) => {
    if (i < 0) return null;
    for (let l = level; l < LEVELS; l++) {
      const p = get(l, Math.floor(i / PART));
      if (p) return i % PART < p.count ? [p, i % PART] : null;
      if (l === best) out.missing = true;
      i = Math.floor(i / 4);
    }
    return null;
  };
  const add = (x, c, lo, hi) => {
    out.lo[x] = Math.min(out.lo[x], lo);
    out.hi[x] = Math.max(out.hi[x], hi);
    for (let b = 0; b < 3; b++) out.bands[3 * x + b] = Math.max(out.bands[3 * x + b], c[0].bands[3 * c[1] + b]);
  };
  if (f < 2) {
    // The line through the samples; the middle of both channels.
    const sample = (i) => {
      const c = column(0, i);
      return c && { c, v: (c[0].lo[c[1]] + c[0].hi[c[1]]) / 65536 };
    };
    for (let x = 0; x < n; x++) {
      const [from, to] = [(k0 + x) * f, (k0 + x + 1) * f];
      for (let i = Math.floor(from); i < to; i++) {
        const [a, b] = [sample(i), sample(i + 1)];
        if (!a) continue;
        const between = (t) => a.v + ((b ?? a).v - a.v) * Math.max(0, Math.min(1, t - i));
        const ends = [between(from), between(to)];
        add(x, a.c, Math.min(...ends), Math.max(...ends));
      }
    }
    return out;
  }
  const step = 4 ** best;
  for (let x = 0; x < n; x++) {
    // Every column belongs to one pixel only.
    const a = Math.floor((k0 + x) * f / step);
    const b = Math.max(a + 1, Math.floor((k0 + x + 1) * f / step));
    for (let i = a; i < b; i++) {
      const c = column(best, i);
      if (c) add(x, c, c[0].lo[c[1]] / 32768, c[0].hi[c[1]] / 32768);
    }
  }
  return out;
}

// As the 32 bits of one pixel, with the red in the lowest byte.
const pixel = (color) => {
  const v = parseInt(color.slice(1), 16);
  return (0xff << 24 | (v & 255) << 16 | v & 0xff00 | v >> 16) >>> 0;
};
const BAND_PIXELS = BANDS.map(pixel);
const ONE_PIXEL = pixel(ONE);
const EMPTY = '#0f1115';
const EMPTY_PIXEL = pixel(EMPTY);

/** Paints a shape into the pixels of a picture that is as wide as the shape. */
export function paint(pixels, height, s, f, colored) {
  const width = s.lo.length;
  const middle = height / 2;
  const line = (x, from, to, color) => {
    const top = Math.max(0, Math.min(height - 1, Math.round(from)));
    const end = Math.max(top + 1, Math.min(height, Math.round(to)));
    for (let y = top; y < end; y++) pixels[y * width + x] = color;
  };
  for (let x = 0; x < width; x++) {
    if (s.lo[x] > s.hi[x]) continue;
    // The outer shape is that of the samples, in the colour of the strongest band; the others lie inside it.
    const heights = colored ? bandHeights([s.bands[3 * x], s.bands[3 * x + 1], s.bands[3 * x + 2]]) : null;
    const order = colored ? drawOrder(heights) : null;
    const thick = f < 2 ? 0.8 : 0;
    line(x, middle - s.hi[x] * middle - thick, middle - s.lo[x] * middle + thick, colored ? BAND_PIXELS[order[0]] : ONE_PIXEL);
    if (!colored || f < 2) continue;
    for (const b of order.slice(1)) {
      const [lo, hi] = [Math.max(s.lo[x], -heights[b]), Math.min(s.hi[x], heights[b])];
      if ((hi - lo) * middle >= 1) line(x, middle - hi * middle, middle - lo * middle, BAND_PIXELS[b]);
    }
  }
}

/** Where the track is between two answers of Rust. `now` is in seconds. */
export function clock() {
  let at = 0;
  let since = 0;
  let view = null;
  const wrap = (t) => {
    const l = view?.loop;
    return l?.on && t >= l.end && at < l.end ? l.start + (t - l.start) % (l.end - l.start) : t;
  };
  const now = (time) => (view?.playing ? wrap(at + Math.max(0, Math.min(1, time - since)) * view.tempo) : at);
  return {
    now,
    sync(next, time) {
      const expected = now(time);
      const off = next.heard - expected;
      // Answers come a little early or late; that must not be seen as trembling.
      const smooth = view?.playing && next.playing && view.serial === next.serial && Math.abs(off) < 0.04;
      at = smooth ? expected + off * 0.1 : next.heard;
      [since, view] = [time, next];
    },
  };
}

/** Every how many beats a line is drawn when a beat is `width` pixels wide. */
export function lineEvery(width, room = 7) {
  let every = 1;
  while (every * width < room) every *= every === 1 ? 4 : 2;
  return every;
}

/** The whole track. Columns are [peak, low, mid, high]; the top 6 pixels are for the bar lines. */
export function overview(canvas, columns, colored) {
  const c = canvas.getContext('2d');
  const { width, height } = canvas;
  c.clearRect(0, 0, width, height);
  const wide = Math.max(1, width / columns.length);
  columns.forEach(([peak, ...levels], i) => {
    const x = i * width / columns.length;
    if (colored) {
      drawBands(c, levels, x, wide, 6, height - 6);
      return;
    }
    const tall = peak / 255 * (height - 6);
    c.fillStyle = ONE;
    c.fillRect(x, 6 + (height - 6 - tall) / 2, wide, tall);
  });
}

// ---- the zoomed view

/** Seconds as they are heard in one pixel of the page, for each deck. */
const zoom = [0.004, 0.004];
let choices = { bands: true, linked: true };
/** Until the user zooms, 8 beats are shown. */
let touched = false;
/** So many pixels more are drawn at once: a change of the hidden picture costs a copy of all of it. */
const AHEAD = 128;
const views = [];
let timer = null;
let slow = 0;
/** 1, or 2 when this computer is too slow for every pixel. */
let coarse = 1;

export function setChoices(next) {
  if (choices.bands !== next.bands || choices.linked !== next.linked) {
    choices = next;
    if (choices.linked) zoom[1] = zoom[0];
    redraw();
  }
}

/** Milliseconds between two pictures. When everything changes from one to the next nobody can read it. */
const [FRAME, RACING] = [40, 80];
/** With both decks playing on a big screen: two wide waveforms are most of the work of this window. */
const BOTH = 50;
const WIDE = 1600;

export function redraw() {
  clearTimeout(timer);
  timer = null;
  const start = performance.now();
  let moving = Math.max(...views.map((v) => v.draw()));
  if (moving === FRAME && views.every((v) => v.playing()) && views.reduce((sum, v) => sum + v.el.clientWidth, 0) > WIDE) moving = BOTH;
  const took = performance.now() - start;
  // A track that has just been loaded takes a few slow pictures; that says nothing about this computer.
  slow = slow * 0.9 + Math.min(took, 20) * 0.1;
  if (slow > 12 && coarse === 1) {
    coarse = 2;
    slow = 0;
  }
  if (moving) timer = setTimeout(redraw, Math.max(5, moving - took));
}

function setZoom(index, seconds) {
  const longest = Math.max(...views.map((v, i) => (choices.linked || i === index ? v.whole() : 0)));
  const next = Math.max(1 / (16 * 44100), Math.min(longest || 0.004, seconds));
  if (choices.linked) zoom.fill(next);
  else zoom[index] = next;
}

function keys(e) {
  if (!['+', '=', '-'].includes(e.key) || e.ctrlKey || e.altKey || e.metaKey) return;
  if (e.target.closest?.('input, select, textarea, dialog')) return;
  const own = views.findIndex((v) => v.el.closest('.deck')?.contains(document.activeElement) || v.el.matches(':hover'));
  e.preventDefault();
  views[Math.max(0, own)]?.scale(e.key === '-' ? 1 / 1.4 : 1.4);
}

/** `shift(ms, taken)` moves the grid and calls `taken` when it is done; `get(level, part)` asks Rust; `locked()` says whether the grid must stay. */
export function detail(index, { label, get, shift, locked }) {
  const canvas = h('canvas', { width: 1, height: 1 });
  const follow = h('button', { type: 'button', hidden: true, title: 'Show the play position again', onclick: () => track() }, 'Follow');
  const tool = (text, title, by) => h('button', { type: 'button', title, 'aria-label': `${title}, ${label}`, onclick: () => scale(by) }, text);
  const el = h('div', {
    class: 'detail',
    role: 'img',
    'aria-label': `Waveform of ${label}`,
  }, canvas, h('span', { class: 'zoom' }, follow, tool('−', 'Show more of the track', 1 / 1.4), tool('+', 'Zoom in', 1.4)));
  const strip = document.createElement('canvas');
  const time = clock();
  let info = null;
  let view = null;
  /** The frame at the left edge, or null while the play position is in the middle. */
  let left = null;
  /** What the strip holds: the pixels from `from` to `from` plus its width. */
  let shown = { key: '', from: 0 };
  let parts = new Map();
  let running = 0;
  let wanted = [];
  let version = 0;
  let pending = 0;
  /** Points with `at`, `color` and `flag`, and a number that changes with them. */
  let cues = [];
  let cueKey = 0;
  let racing = false;
  /** What the picture on the screen was made of. */
  let drawn = '';

  // Frames per pixel of the page, and of the canvas.
  const perPixel = () => zoom[index] * info.rate * view.tempo;
  const ratio = () => canvas.width / Math.max(1, el.clientWidth);
  const position = () => time.now(performance.now() / 1000) * info.rate;
  const edge = (at = position()) => left ?? at - el.clientWidth / 2 * perPixel();

  function track() {
    left = null;
    follow.hidden = true;
    redraw();
  }
  function scrollTo(frame) {
    const wide = el.clientWidth * perPixel();
    left = Math.max(-wide / 2, Math.min(info.frames - wide / 2, frame));
    follow.hidden = false;
    redraw();
  }
  /** Around `x`, a pixel of the page; the play position stays where it is while the view follows it. */
  function scale(by, x = el.clientWidth / 2) {
    if (!info) return;
    const at = edge() + x * perPixel();
    touched = true;
    setZoom(index, zoom[index] / by);
    if (left !== null || (!view.playing && Math.abs(x - el.clientWidth / 2) > 1)) scrollTo(at - x * perPixel());
    else redraw();
  }

  function load() {
    while (running < 3 && wanted.length) {
      const [level, i] = wanted.shift();
      const key = `${level}:${i}`;
      const mine = parts;
      running += 1;
      get(level, i).then((hex) => {
        running -= 1;
        if (mine === parts) {
          if (typeof hex === 'string') {
            parts.set(key, unpack(hex));
            // The oldest go; what is seen now is never that old.
            while (parts.size > 60) parts.delete(parts.keys().next().value);
            version += 1;
          } else parts.delete(key);
          if (!timer || !view?.playing) redraw();
        }
        load();
      });
    }
  }
  const part = (level, i) => {
    const key = `${level}:${i}`;
    const found = parts.get(key);
    // Gone before it would be here.
    if (!found && racing && level < 2) return null;
    // Also the coarse whole, to have something to show at once.
    if (found === undefined && i * PART * 4 ** level < info.frames) {
      parts.set(key, null);
      wanted.unshift([level, i]);
      wanted.length = Math.min(wanted.length, 12);
      load();
    }
    return found ?? null;
  };
  // A request that was pushed out of the list may be asked for again.
  const tidyRequests = () => {
    for (const [key, p] of parts) {
      if (p === null && running === 0 && !wanted.length) parts.delete(key);
    }
  };

  /** Pixels from `from` on, where pixel k is always painted at k modulo the width. */
  function fill(from, count, f, height) {
    const c = strip.getContext('2d', { alpha: false });
    const s = shape(from, count, f, part);
    const picture = c.createImageData(count, height);
    const pixels = new Uint32Array(picture.data.buffer).fill(EMPTY_PIXEL);
    paint(pixels, height, s, f, choices.bands);
    const x = ((from % strip.width) + strip.width) % strip.width;
    c.putImageData(picture, x, 0);
    if (x + count > strip.width) c.putImageData(picture, x - strip.width, 0);
    return s.missing;
  }

  /** Gives the time until the next picture, 0 when nothing moves. */
  function draw() {
    const c = canvas.getContext('2d', { alpha: false });
    const box = el.clientWidth;
    if (!box) return 0;
    const dense = devicePixelRatio / coarse;
    const [width, height] = [Math.round(box * dense), Math.round(el.clientHeight * dense)];
    if (canvas.width !== width || canvas.height !== height) {
      Object.assign(canvas, { width, height });
      drawn = '';
    }
    if (!info || !view) {
      drawn = '';
      c.fillStyle = EMPTY;
      c.fillRect(0, 0, width, height);
      return 0;
    }
    const now = position();
    const f = perPixel() / ratio();
    const from = Math.round(edge(now) / f);
    const wide = width + AHEAD;
    if (strip.width !== wide || strip.height !== height) {
      Object.assign(strip, { width: wide, height });
      shown.key = '';
    }
    racing = view.playing && left === null && 0.033 * info.rate * view.tempo / f > width / 2;
    const key = `${f}|${choices.bands}|${racing}`;
    let missing = shown.missing;
    let first = shown.from;
    if (key !== shown.key || Math.abs(from - first) >= width || (missing && version !== shown.version)) {
      missing = fill(from, wide, f, height);
      first = from;
    } else if (from < first) {
      missing = fill(from, first - from, f, height) || missing;
      first = from;
    } else if (from + width > first + wide) {
      missing = fill(first + wide, from - first, f, height) || missing;
      first = from;
    }
    shown = { key, from: first, missing, version };
    if (missing) tidyRequests();
    const next = racing ? RACING : FRAME;
    const wait = view.playing && !document.hidden ? next : 0;
    const place = Math.round(now / f - from);
    const { loop, loop_in: start, bpm, first_beat: one } = view;
    const picture = [key, from, place, version, width, height, info.serial, bpm, one, pending, cueKey, start, loop?.start, loop?.end, loop?.on].join();
    if (picture === drawn) return wait;
    drawn = picture;
    const at = ((from % wide) + wide) % wide;
    const some = Math.min(width, wide - at);
    c.drawImage(strip, at, 0, some, height, 0, 0, some, height);
    if (some < width) c.drawImage(strip, 0, 0, width - some, height, some, 0, width - some, height);
    over(c, width, height, f, from, place);
    return wait;
  }

  /** Lines, loop, marks and the play position. */
  function over(c, width, height, f, from, place) {
    const x = (seconds) => Math.round(seconds * info.rate / f - from);
    const { loop, bpm } = view;
    if (loop) {
      const [a, b] = [x(loop.start), x(loop.end)];
      c.fillStyle = loop.on ? 'rgb(255 176 32 / 0.22)' : 'rgb(164 173 189 / 0.14)';
      c.fillRect(a, 0, Math.max(1, b - a), height);
      c.fillStyle = loop.on ? '#ffb020' : '#a4adbd';
      c.fillRect(a, 0, 2, height);
      c.fillRect(b - 2, 0, 2, height);
    } else if (view.loop_in !== null) {
      c.fillStyle = '#ffb020';
      c.fillRect(x(view.loop_in), 0, 2, height);
    }
    const unit = Math.max(1, Math.round(ratio()));
    if (bpm) {
      const first = view.first_beat + pending / 1000;
      const beat = 60 / bpm;
      const every = lineEvery(beat * info.rate / f, 7 * unit);
      const start = Math.max(0, Math.ceil((from * f / info.rate - first) / beat / every) * every);
      const end = Math.min(info.seconds, (from + width) * f / info.rate);
      for (let i = start; first + i * beat <= end; i += every) {
        const bar = i % 4 === 0;
        const strong = every > 1 ? i % (every * 4) === 0 : bar;
        c.fillStyle = strong ? 'rgb(255 255 255 / 0.75)' : 'rgb(255 255 255 / 0.3)';
        c.fillRect(x(first + i * beat), 0, strong ? unit : 1, strong ? height : height - 4 * unit);
      }
      mark(c, x(first), '1', '#ffffff', unit);
    }
    for (const { at: seconds, color, flag } of cues) {
      const at = x(seconds);
      if (at < -200 * unit || at > width) continue;
      c.fillStyle = color;
      c.fillRect(at, 0, 2 * unit, height);
      mark(c, at, flag, color, unit, 12 * unit, 4 + 6.2 * flag.length);
    }
    c.fillStyle = '#ff5a4d';
    c.fillRect(place - unit, 0, 2 * unit, height);
  }

  /** A small flag, `top` pixels from the top. */
  function mark(c, at, text, color, unit, top = 0, wide = 10) {
    if (at < -wide * unit || at > canvas.width) return;
    c.fillStyle = color;
    c.fillRect(at, top, wide * unit, 11 * unit);
    c.fillStyle = EMPTY;
    c.font = `bold ${10 * unit}px sans-serif`;
    c.fillText(text, at + 2 * unit, top + 9 * unit);
  }

  el.addEventListener('wheel', (e) => {
    e.preventDefault();
    const n = notches(e);
    if (!info || !n) return;
    if (e.shiftKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) scrollTo(edge() - n * 0.1 * el.clientWidth * perPixel());
    else scale(1.4 ** Math.max(-3, Math.min(3, n)), e.clientX - el.getBoundingClientRect().left);
  }, { passive: false });
  let drag = null;
  canvas.addEventListener('pointerdown', (e) => {
    if (e.button !== 0 || !info) return;
    canvas.setPointerCapture(e.pointerId);
    const grid = e.altKey && Boolean(view.bpm) && !locked();
    drag = { x: e.clientX, grid, left: edge(), moved: false };
  });
  canvas.addEventListener('pointermove', (e) => {
    if (!drag || (!drag.moved && Math.abs(e.clientX - drag.x) < 2)) return;
    const by = (e.clientX - drag.x) * perPixel();
    if (drag.grid) {
      pending += by / info.rate * 1000;
      drag.x = e.clientX;
      redraw();
      sendShift();
    } else {
      scrollTo(drag.left - by);
    }
    drag.moved = true;
  });
  for (const end of ['pointerup', 'pointercancel', 'lostpointercapture']) canvas.addEventListener(end, () => (drag = null));
  let sending = false;
  async function sendShift() {
    if (sending) return;
    sending = true;
    // In tenths of a millisecond; what is left counts for the next one.
    for (let ms; (ms = Math.round(pending * 10) / 10);) {
      const taken = pending;
      const done = await shift(ms, () => (pending -= ms));
      if (!done) {
        pending -= taken;
        break;
      }
    }
    if (!drag) pending = 0;
    sending = false;
    redraw();
  }
  canvas.addEventListener('dblclick', () => {
    if (info) eight(true);
  });
  function eight(yes) {
    if (yes) touched = true;
    if (info && view && el.clientWidth) setZoom(index, 8 * 60 / (view.bpm ?? 120) / view.tempo / el.clientWidth);
    if (yes) track();
  }

  const own = {
    el,
    draw,
    scale,
    playing: () => Boolean(info && view?.playing),
    /** The most seconds a pixel can show: the whole track. */
    whole: () => (info && el.clientWidth ? info.seconds / view.tempo / el.clientWidth : 0),
    load(next) {
      info = next;
      parts = new Map();
      wanted = [];
      left = null;
      follow.hidden = true;
      shown.key = '';
      if (!touched) eight(false);
      redraw();
    },
    cues(next) {
      cues = next;
      cueKey += 1;
      redraw();
    },
    show(next) {
      const started = next.playing && !view?.playing;
      time.sync(next, performance.now() / 1000);
      view = next;
      if (started && left !== null && !drag) track();
      else if (!view.playing || !timer) redraw();
    },
  };
  if (!views.length) document.addEventListener('keydown', keys);
  views[index] = own;
  new ResizeObserver(() => {
    if (!touched) eight(false);
    redraw();
  }).observe(el);
  return own;
}
