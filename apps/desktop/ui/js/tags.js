// Tags: make, rename, merge and delete them, settle the suggested ones, and give them to tracks.

import { ask, confirm, dialog, message } from './app.js';
import { count, h } from './dom.js';

const view = { search: '', tag: '', untagged: false };

/** A tag chosen from `tags` with a list; `use` gets its id. The list goes back to its first line. */
export function tagSelect(tags, label, use, attrs = {}) {
  const el = h('select', { ...attrs, 'aria-label': attrs['aria-label'] ?? label, onchange: () => {
    const id = Number(el.value);
    el.value = '';
    if (id) use(id);
  } }, h('option', { value: '' }, label), tags.map((t) => h('option', { value: t.id }, `${t.name} (${t.tracks})`)));
  return el;
}

/** Gives tags to the tracks `ids` or takes them off. `name` is the one track, when it is only one. */
export async function tagDialog(ids, name) {
  let tags = await ask('tags', {});
  let on = tags && await ask('tags_of', { ids });
  if (!on) return;
  const list = h('ul', { class: 'names tagging' });
  const text = h('input', { type: 'text', maxlength: '60', required: true, placeholder: 'New tag', 'aria-label': 'Name of the new tag' });
  const change = async (cmd, args) => {
    const now = await ask(cmd, args);
    if (now) tags = now;
    on = (await ask('tags_of', { ids })) ?? on;
    draw();
    return Boolean(now);
  };
  function draw() {
    const rows = tags.filter((t) => t.own || on[t.id]?.suggested).map((t) => {
      const { has = 0, suggested = 0 } = on[t.id] ?? {};
      const box = h('input', { type: 'checkbox', checked: has === ids.length, onchange: () => change('tag_set', { tag: t.id, ids, on: box.checked }) });
      box.indeterminate = has > 0 && has < ids.length;
      const note = [
        box.indeterminate ? `${has} of ${ids.length}` : '',
        suggested ? (ids.length > 1 ? `suggested for ${suggested}` : 'suggested') : '',
      ].filter(Boolean).join(', ');
      return h('li', {}, h('label', { class: 'check' }, box, t.name, note ? h('span', { class: 'dim' }, note) : null));
    });
    // The box that was just ticked keeps the focus.
    const at = [...list.children].findIndex((li) => li.contains(document.activeElement));
    list.replaceChildren(...(rows.length ? rows : [h('li', { class: 'dim' }, 'No tags yet. Make the first one below.')]));
    if (at >= 0) list.children[at]?.querySelector('input')?.focus();
  }
  const create = async (e) => {
    e.preventDefault();
    const known = tags.find((t) => t.own && t.name.toLowerCase() === text.value.trim().toLowerCase());
    if (!known && !(await change('tag_create', { name: text.value }))) return;
    const tag = known ?? tags.find((t) => t.name === text.value.trim().replace(/\s+/g, ' '));
    if (tag && await change('tag_set', { tag: tag.id, ids, on: true })) text.value = '';
  };
  draw();
  await dialog(ids.length > 1 ? `Tags of ${count(ids.length, 'track')}` : `Tags of ${name}`,
    h('div', {}, list, h('form', { class: 'row', onsubmit: create }, text, h('button', { type: 'submit' }, 'Add'))),
    [{ label: 'Close', value: null, class: 'primary' }]);
}

export async function tagManager(box, back) {
  let tags = (await ask('tags', {})) ?? [];
  const chosen = new Set();
  const own = h('div', {});
  const open = h('div', {});
  const tracks = h('div', {});

  const change = async (cmd, args) => {
    const now = await ask(cmd, args);
    if (!now) return false;
    tags = now;
    drawOwn();
    drawOpen();
    await find();
    return true;
  };
  const name = (id) => tags.find((t) => t.id === id)?.name ?? '';
  const mine = () => tags.filter((t) => t.own);

  function drawOwn() {
    const text = h('input', { type: 'text', maxlength: '60', required: true, 'aria-label': 'Name of the new tag', placeholder: 'New tag' });
    const create = async (e) => {
      e.preventDefault();
      if (await change('tag_create', { name: text.value })) text.value = '';
    };
    const row = (t) => {
      const input = h('input', { type: 'text', value: t.name, maxlength: '60', 'aria-label': `Name of ${t.name}` });
      const rename = async () => {
        if (input.value === t.name) return;
        if (!(await change('tag_rename', { id: t.id, name: input.value }))) input.value = t.name;
      };
      input.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') input.blur();
      });
      input.addEventListener('change', rename);
      const merge = async (into) => {
        const yes = await confirm(`Merge ${t.name} into ${name(into)}?`, [
          `${count(t.tracks, 'track')} with ${t.name} get ${name(into)} instead.`,
          `${t.name} is gone after that. This cannot be taken back.`,
        ], 'Merge');
        if (yes) await change('tag_merge', { from: t.id, into });
      };
      const remove = async () => {
        const yes = await confirm(`Delete the tag ${t.name}?`, [
          `It is taken off ${count(t.tracks, 'track')}. The music files stay as they are.`,
          'This cannot be taken back.',
        ], 'Delete the tag', { danger: true });
        if (yes) await change('tag_delete', { id: t.id });
      };
      return h('tr', {},
        h('td', {}, input),
        h('td', { class: 'num' }, String(t.tracks)),
        h('td', { class: 'row tight' },
          tagSelect(mine().filter((o) => o.id !== t.id), 'Merge into...', merge, { 'aria-label': `Merge ${t.name} into` }),
          h('button', { type: 'button', onclick: remove, 'aria-label': `Delete ${t.name}` }, 'Delete')));
    };
    own.replaceChildren(
      h('h2', {}, 'Your tags'),
      h('form', { class: 'row', onsubmit: create }, text, h('button', { type: 'submit' }, 'Create')),
      mine().length
        ? h('table', {}, h('thead', {}, h('tr', {}, ['Tag', 'Tracks', ''].map((t) => h('th', {}, t)))), h('tbody', {}, mine().map(row)))
        : h('p', { class: 'dim' }, 'None yet. Create one, or accept suggestions.'));
  }

  function drawOpen() {
    const list = tags.filter((t) => t.suggested).sort((a, b) => b.suggested - a.suggested);
    const look = async () => {
      const now = await ask('tag_suggest', {});
      if (!now) return;
      tags = now;
      drawOpen();
      if (!tags.some((t) => t.suggested)) message('No new suggestions.', 'note');
    };
    const row = (t) => {
      const more = h('div', {});
      const show = async () => {
        if (more.children.length) {
          more.replaceChildren();
          return;
        }
        const found = await ask('tag_tracks', { suggested: t.id });
        if (!found) return;
        const settle = (cmd, id) => change(cmd, { tag: t.id, ids: [id] });
        more.replaceChildren(h('ul', { class: 'names' }, found.rows.map((r) => h('li', {},
          h('span', { class: 'grow' }, r.name, h('span', { class: 'dim' }, `  ${r.folder ?? ''}`)),
          h('button', { type: 'button', onclick: () => settle('tag_accept', r.id), 'aria-label': `Accept ${t.name} for ${r.name}` }, 'Accept'),
          h('button', { type: 'button', onclick: () => settle('tag_refuse', r.id), 'aria-label': `Refuse ${t.name} for ${r.name}` }, 'Refuse')))),
        found.total > found.rows.length ? h('p', { class: 'dim' }, `The first ${found.rows.length} of ${found.total}.`) : '');
      };
      return h('li', {},
        h('div', { class: 'row' },
          h('strong', { class: 'grow' }, t.name),
          h('span', { class: 'num dim' }, count(t.suggested, 'track')),
          h('button', { type: 'button', onclick: () => change('tag_accept', { tag: t.id }), 'aria-label': `Accept ${t.name} for all` }, 'Accept all'),
          h('button', { type: 'button', onclick: () => change('tag_refuse', { tag: t.id }), 'aria-label': `Refuse ${t.name} for all` }, 'Refuse all'),
          h('button', { type: 'button', class: 'plain', onclick: show, 'aria-label': `Show the tracks of ${t.name}` }, 'Show')),
        more);
    };
    open.replaceChildren(
      h('h2', {}, 'Suggested'),
      h('p', { class: 'hint' }, 'From the genre in the files and the names of your folders. A suggestion counts only after you accept it.'),
      h('button', { type: 'button', onclick: look }, 'Look for suggestions'),
      h('ul', { class: 'suggestions' }, list.slice(0, 100).map(row)),
      list.length > 100 ? h('p', { class: 'dim' }, `${list.length - 100} more with fewer tracks. Accept or refuse some to see them.`) : '');
  }

  let asked = 0;
  async function find() {
    const now = ++asked;
    const found = await ask('tag_tracks', { search: view.search, untagged: view.untagged, tag: view.tag ? Number(view.tag) : null, limit: 100 });
    if (!found || now !== asked) return;
    chosen.clear();
    const label = h('span', { class: 'dim num' });
    const told = () => (label.textContent = `${chosen.size} chosen of ${count(found.total, 'track')}`);
    const boxes = found.rows.map((r) => h('input', {
      type: 'checkbox',
      'aria-label': `Choose ${r.name}`,
      onchange: (e) => {
        if (e.target.checked) chosen.add(r.id);
        else chosen.delete(r.id);
        told();
      },
    }));
    const every = h('input', { type: 'checkbox', 'aria-label': 'Choose all shown', onchange: () => boxes.forEach((b, i) => {
      b.checked = every.checked;
      if (every.checked) chosen.add(found.rows[i].id);
      else chosen.delete(found.rows[i].id);
      told();
    }) });
    const give = (on) => async (tag) => {
      if (!chosen.size) {
        message('Choose tracks first.', 'note');
        return;
      }
      await change('tag_set', { tag, ids: [...chosen], on });
    };
    told();
    tracks.replaceChildren(
      h('div', { class: 'row' }, label,
        tagSelect(mine(), 'Give a tag...', give(true)),
        tagSelect(mine(), 'Take off a tag...', give(false))),
      h('table', {},
        h('thead', {}, h('tr', {}, h('th', {}, every), ['Track', 'Folder', 'Tags'].map((t) => h('th', {}, t)))),
        h('tbody', {}, found.rows.map((r, i) => h('tr', {},
          h('td', {}, boxes[i]),
          h('td', {}, r.name),
          h('td', { class: 'dim path' }, r.folder),
          h('td', {}, r.tags.map((t) => h('span', { class: `tag${t.suggested ? ' maybe' : ''}`, title: t.suggested ? 'only suggested' : null }, name(t.id)))))))),
      found.total > found.rows.length ? h('p', { class: 'dim' }, `The first ${found.rows.length} of ${found.total}. Search for more.`) : '');
  }

  let wait;
  const search = h('input', { type: 'search', value: view.search, spellcheck: 'false', placeholder: 'Artist, title, folder', 'aria-label': 'Search tracks', oninput: (e) => {
    view.search = e.target.value;
    clearTimeout(wait);
    wait = setTimeout(find, 200);
  } });
  drawOwn();
  drawOpen();
  view.tag = '';
  box.replaceChildren(
    h('div', { class: 'row' }, h('h1', { class: 'grow' }, 'Tags'), h('button', { type: 'button', class: 'primary', onclick: back }, 'Back to the set')),
    h('div', { class: 'tagpage' },
      h('section', {}, own),
      h('section', {}, open),
      h('section', { class: 'wide' },
        h('h2', {}, 'Give tags to tracks'),
        h('div', { class: 'row' }, search,
          h('label', { class: 'check' }, h('input', { type: 'checkbox', checked: view.untagged, onchange: (e) => {
            view.untagged = e.target.checked;
            find();
          } }), 'Only tracks without a tag')),
        tracks)));
  await find();
}
