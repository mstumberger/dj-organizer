// The search box of the set builder, like the jump box of Winamp: type, arrows, Enter.

import { ask, call, message, trackName } from './app.js';
import { h, keyChip } from './dom.js';
import { deckButtons, loadDeck } from './decks.js';

/** The deck this box played on last: the next track is heard there again. */
let heard = null;

/** An empty deck, else one that rests, else none. A deck that still plays what was heard here is free too. */
export function freeDeck(view, last = null) {
  if (view.mix?.running) return null;
  const { decks } = view;
  if (last && decks[last.deck]?.serial === last.serial) return last.deck;
  const empty = decks.findIndex((d) => !d.serial && !d.playing);
  const rests = empty >= 0 ? empty : decks.findIndex((d) => !d.playing);
  return rests >= 0 ? rests : null;
}

async function hear(track) {
  const view = await ask('player', {});
  if (!view) return;
  const deck = freeDeck(view, heard);
  if (deck === null) return void message(view.mix?.running ? 'The mix preview uses both decks. Stop it first.' : 'Both decks play. Stop one of them first.', 'note');
  await loadDeck(deck, track);
  const now = await ask('player', {});
  // Loading failed and has said so.
  if (!now || now.decks[deck].serial === view.decks[deck].serial) return;
  const playing = await ask('deck', { deck, action: 'play' });
  if (playing) heard = { deck, serial: playing.decks[deck].serial };
}

/** How far a value is from the drawn flow. */
export const off = (value, wanted, digits) => {
  if (wanted === null || wanted === undefined) return null;
  const by = value - wanted;
  const text = `${by > 0 ? '+' : ''}${by.toFixed(digits)}`;
  return h('small', { class: 'offby', title: `your flow asks for ${wanted.toFixed(digits)}` }, Number(by.toFixed(digits)) === 0 ? '=' : text);
};

let boxes = 0;

/**
 * `find(search, fresh)` gives `{ rows, total }`. `word(row)` is what taking a row does, or null where it
 * cannot be taken. `take(row)` does it. `grab(event, row, handle)` starts a drag, where there is one.
 */
export function finder({ label, find, word, take, close, grab = null }) {
  const id = `finder-${++boxes}`;
  let rows = [];
  let active = -1;
  let asked = 0;
  let answer = Promise.resolve();

  const input = h('input', {
    type: 'search',
    spellcheck: 'false',
    autocomplete: 'off',
    role: 'combobox',
    'aria-expanded': 'true',
    'aria-controls': id,
    'aria-label': label,
    placeholder: 'Search all tracks',
  });
  const status = h('span', { class: 'dim', role: 'status' });
  const list = h('ul', { id, role: 'listbox', 'aria-label': label });
  const el = h('div', { class: 'finder' },
    h('div', { class: 'row' }, input, status,
      h('span', { class: 'hint grow' }, 'Enter takes, Shift+Enter plays on a free deck'),
      h('button', { type: 'button', class: 'plain', onclick: () => close() }, 'Close')),
    list);

  function choose(i) {
    list.children[active]?.setAttribute('aria-selected', 'false');
    active = rows.length ? Math.max(0, Math.min(rows.length - 1, i)) : -1;
    const now = list.children[active];
    if (!now) return void input.removeAttribute('aria-activedescendant');
    now.setAttribute('aria-selected', 'true');
    input.setAttribute('aria-activedescendant', now.id);
    now.scrollIntoView?.({ block: 'nearest' });
  }

  function line(row, i) {
    const does = word(row);
    const why = row.why ? h('span', { class: 'bad' }, `${row.reason || row.next ? ' ' : ''}${row.why}`) : null;
    const name = trackName(row);
    const item = h('li', {
      id: `${id}-${i}`,
      role: 'option',
      class: `${row.fits ? '' : 'odd'}${grab && does ? ' grab' : ''}`,
      'aria-selected': 'false',
      // The hand is on the mouse, the keys stay with the search.
      onmousedown: (e) => e.preventDefault(),
      onpointerdown: (e) => {
        if (e.target.closest?.('button')) return;
        choose(i);
        if (grab && does) grab(e, row, item);
      },
      ondblclick: (e) => {
        if (!e.target.closest?.('button') && does) take(row);
      },
    },
    h('button', { type: 'button', tabindex: '-1', disabled: !does, onclick: () => take(row), 'aria-label': `${does ?? 'Cannot be used'}: ${name}` }, does ?? '-'),
    h('div', { class: 'grow' },
      h('div', { class: 'title', title: row.file }, name),
      h('div', { class: 'reason' }, [row.reason, row.next && `then ${row.next}`].filter(Boolean).join('; '), why)),
    h('span', { class: 'num' }, row.bpm?.toFixed(1) ?? '-', row.bpm ? off(row.bpm, row.wish_bpm, 1) : null),
    keyChip(row.key, row.key_source, row.guess),
    h('span', { class: 'num' }, row.energy ? `E${row.energy}` : '', row.energy ? off(row.energy, row.wish_energy, 0) : null),
    deckButtons(row, '-1'));
    return item;
  }

  async function search(fresh = false) {
    const own = ++asked;
    let found;
    try {
      found = await call('set_search', find(input.value, fresh));
    } catch (error) {
      if (own === asked) message(String(error));
      return;
    }
    // Only the newest answer counts, in whatever order they come.
    if (own !== asked) return;
    rows = found.rows;
    list.replaceChildren(...rows.map(line));
    status.textContent = !rows.length ? (input.value.trim() ? 'No track has all these words.' : 'No track fits here. Type to search all of them.')
      : !input.value.trim() ? 'Best fits' : found.total > rows.length ? `${rows.length} of ${found.total.toLocaleString('en')}` : '';
    choose(0);
  }

  input.addEventListener('input', () => {
    answer = search();
  });
  input.addEventListener('keydown', async (e) => {
    const to = { ArrowDown: active + 1, ArrowUp: active - 1, PageDown: active + 8, PageUp: active - 8 }[e.key];
    if (to !== undefined) choose(to);
    else if (e.key === 'Escape') close();
    else if (e.key !== 'Enter' || e.isComposing) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key !== 'Enter') return;
    const { shiftKey } = e;
    // What was typed last may still be on its way: Enter means that, not what is still shown.
    let waited;
    do await (waited = answer); while (waited !== answer);
    const row = rows[active];
    if (!row) return;
    if (shiftKey) await hear(row);
    else if (word(row)) await take(row);
  });
  const ready = search(true);
  answer = ready;
  return { el, ready, focus: () => input.focus() };
}
