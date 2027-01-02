import { WAVE_COLORS, bandHeights, drawOrder } from './wavecolors.js';

// Every text from a disk or a tag goes in through textContent: nothing here parses HTML.

const SVG = 'http://www.w3.org/2000/svg';

function fill(el, attrs, children) {
  for (const [name, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (name.startsWith('on')) el.addEventListener(name.slice(2), value);
    else if (name === 'value' || name === 'checked') el[name] = value;
    else el.setAttribute(name, value === true ? '' : String(value));
  }
  for (const child of children.flat(Infinity)) {
    if (child === undefined || child === null || child === false) continue;
    el.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return el;
}

export const h = (tag, attrs = {}, ...children) => fill(document.createElement(tag), attrs, children);
export const svg = (tag, attrs = {}, ...children) => fill(document.createElementNS(SVG, tag), attrs, children);

export const count = (n, one, many = `${one}s`) => `${n.toLocaleString('en')} ${n === 1 ? one : many}`;
export const gigabytes = (bytes) => `${(bytes / 1e9).toFixed(bytes < 1e8 && bytes > 0 ? 3 : 1)} GB`;
export const minutes = (seconds) =>
  seconds === null || seconds === undefined ? '' : `${Math.floor(seconds / 60)}:${String(Math.round(seconds) % 60).padStart(2, '0')}`;

// Camelot colours go round the wheel; A (minor) is darker than B (major). The text says the key too.
export const keySource = (source, guess) => {
  if (source === 'manual') return 'set by you';
  if (source === 'detected') return guess ? 'detected, but not sure' : 'detected';
  return 'from an earlier version, analyse the track again';
};

// A question mark says the analysis is not sure of the key; the title says where it comes from.
export function keyChip(key, source, guess) {
  if (!key) return h('span', { class: 'dim' }, '-');
  const number = parseInt(key, 10);
  const chip = h('span', { class: `key${guess ? ' guess' : ''}`, title: keySource(source, guess) }, guess ? `${key}?` : key);
  chip.style.background = `hsl(${(number - 1) * 30} 70% ${key.endsWith('A') ? 66 : 80}%)`;
  return chip;
}

export function empty(title, text, ...actions) {
  return h('div', { class: 'empty' }, h('h2', {}, title), h('p', {}, text), h('div', { class: 'row' }, actions));
}

/** The folder a path from Rust lies in. A drive of Windows keeps its backslash. */
export function folderOf(path) {
  const sep = path.startsWith('/') ? '/' : '\\';
  const folder = path.slice(0, path.lastIndexOf(sep));
  return folder === '' || folder.endsWith(':') ? folder + sep : folder;
}

const BANDS = [WAVE_COLORS.low, WAVE_COLORS.mid, WAVE_COLORS.high];

/** One column of a waveform: its three bands around the middle of `height` pixels from `top` on. */
export function drawBands(c, levels, x, wide, top, height) {
  const heights = bandHeights(levels);
  for (const band of drawOrder(heights)) {
    const tall = heights[band] * height;
    c.fillStyle = BANDS[band];
    c.fillRect(x, top + (height - tall) / 2, wide, tall);
  }
}

/** The waveform of a table row: 300 columns of [peak, low, mid, high] as hex text. */
export function waveform(hex) {
  const [width, height] = [hex.length / 8, 24];
  const canvas = h('canvas', { class: 'mini', width, height, 'aria-hidden': 'true' });
  const c = canvas.getContext('2d');
  for (let x = 0; x < width; x++) drawBands(c, [2, 4, 6].map((at) => parseInt(hex.slice(x * 8 + at, x * 8 + at + 2), 16)), x, 1, 0, height);
  return canvas;
}
