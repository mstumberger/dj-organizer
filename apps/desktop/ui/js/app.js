// What all screens share: calls into Rust, the running job, messages and dialogs.

import { h } from './dom.js';

const $ = (id) => document.getElementById(id);

export const app = { state: null, busy: null, refresh: () => {} };

export function call(cmd, args = {}, onProgress = () => {}) {
  const { invoke, Channel } = window.__TAURI__.core;
  const channel = new Channel();
  channel.onmessage = onProgress;
  return invoke('api', { cmd, args, onProgress: channel });
}

export function message(text, kind = 'error') {
  const box = h('div', { class: `message ${kind}`, role: kind === 'error' ? 'alert' : 'status' },
    h('pre', {}, text),
    h('button', { type: 'button', class: 'plain', onclick: () => box.remove() }, 'Close'));
  const list = $('messages');
  list.append(box);
  while (list.children.length > 3) list.firstChild.remove();
}

/** A call that shows its own errors. Gives undefined when it failed. */
export async function ask(cmd, args) {
  try {
    return await call(cmd, args);
  } catch (error) {
    message(String(error));
    return undefined;
  }
}

/** A long call with the progress bar. One at a time; Rust enforces it too. */
export async function job(title, cmd, args, { cancel = false } = {}) {
  if (app.busy) {
    message(`${app.busy} is still running. Wait for it to end.`);
    return undefined;
  }
  app.busy = title;
  document.body.classList.add('busy');
  const bar = $('job-bar');
  const button = $('job-cancel');
  $('job').hidden = false;
  $('job-text').textContent = title;
  bar.removeAttribute('value');
  button.hidden = !cancel;
  button.disabled = false;
  button.onclick = () => {
    button.disabled = true;
    $('job-text').textContent = 'Stopping...';
    call('cancel');
  };
  try {
    return await call(cmd, args, (p) => {
      if (button.disabled) return;
      $('job-text').textContent = `${p.step}${p.total ? `: ${p.done} of ${p.total}` : ''} ${p.message}`;
      if (p.total) {
        bar.max = p.total;
        bar.value = p.done;
      } else bar.removeAttribute('value');
    });
  } catch (error) {
    message(String(error));
    return undefined;
  } finally {
    app.busy = null;
    document.body.classList.remove('busy');
    $('job').hidden = true;
  }
}

function dialog(title, body, buttons) {
  return new Promise((resolve) => {
    const back = document.activeElement;
    let answer = null;
    const box = h('dialog', { 'aria-label': title },
      h('h2', {}, title),
      body,
      h('div', { class: 'row end' }, buttons.map((b) =>
        h('button', {
          type: 'button',
          class: b.class,
          disabled: b.disabled,
          onclick: () => {
            answer = b.value;
            box.close();
          },
        }, b.label))));
    box.addEventListener('close', () => {
      box.remove();
      back?.focus?.();
      resolve(typeof answer === 'function' ? answer() : answer);
    });
    document.body.append(box);
    box.showModal();
  });
}

/** Says what will happen; true only when the user agrees. Cancel has the focus. */
export async function confirm(title, lines, yes, { danger = false, extra = null } = {}) {
  const body = h('div', {}, lines.map((l) => h('p', {}, l)), extra);
  return (await dialog(title, body, [
    { label: 'Cancel', value: false },
    { label: yes, value: true, class: danger ? 'danger' : 'primary' },
  ])) === true;
}

/** For what cannot be taken back: the button works only once `word` is typed. */
export function confirmTyped(title, lines, word, yes) {
  const input = h('input', { type: 'text', autocomplete: 'off', spellcheck: 'false' });
  const body = h('div', {},
    lines.map((l) => h('p', {}, l)),
    h('label', { class: 'field' }, `Type ${word} to go on`, input));
  const result = dialog(title, body, [
    { label: 'Cancel', value: null },
    { label: yes, value: () => input.value, class: 'danger', disabled: true },
  ]);
  const button = document.querySelector('dialog button.danger');
  input.addEventListener('input', () => {
    button.disabled = input.value.trim() !== word;
  });
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !button.disabled) button.click();
  });
  input.focus();
  return result;
}

/** A folder chosen by walking the disk. Gives its path, or null. */
export async function chooseFolder(title, start, use = 'Use this folder') {
  let current = null;
  const where = h('p', { class: 'path' });
  const list = h('ul', { class: 'folders' });
  const typed = h('input', { type: 'text', spellcheck: 'false' });
  const show = async (path) => {
    const found = await ask('folders', { path });
    if (!found) return;
    current = found.path;
    where.textContent = `Open now: ${found.path}`;
    typed.value = found.path;
    const item = (label, target) =>
      h('li', {}, h('button', { type: 'button', class: 'plain', onclick: () => show(target) }, label));
    list.replaceChildren(
      ...(found.parent ? [item('Up one folder', found.parent)] : []),
      ...found.folders.map((f) => item(f.name, f.path)));
    list.querySelector('button')?.focus();
  };
  typed.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') show(typed.value);
  });
  const body = h('div', {}, where, list,
    h('label', { class: 'field' }, 'Or type a path and press Enter', typed));
  const result = dialog(title, body, [
    { label: 'Cancel', value: null },
    // The typed text counts, so that a new folder can be named.
    { label: use, value: () => typed.value.trim() || current, class: 'primary' },
  ]);
  await show(start ?? undefined);
  return result;
}

export async function chooseHome() {
  const path = await chooseFolder('Choose the master folder', app.state?.home, 'Make this the master folder');
  if (!path) return;
  let done = await ask('set_home', { path });
  if (done?.missing) {
    const yes = await confirm('This folder does not exist', [
      `dj-organizer can create ${done.path}.`,
      'It will hold your tracks, playlists and the library.',
    ], 'Create the folder');
    if (!yes) return;
    done = await ask('set_home', { path, create: true });
  }
  if (done) await app.refresh(true);
}

/** Picks one track of the library by searching. Gives the row, or null. */
export function pickTrack(title) {
  let chosen = null;
  const list = h('ul', { class: 'folders' });
  const search = h('input', { type: 'search', spellcheck: 'false' });
  const body = h('div', {}, h('label', { class: 'field' }, 'Search', search), list);
  const find = async () => {
    const found = await ask('tracks', { search: search.value, limit: 30 });
    if (!found) return;
    list.replaceChildren(...found.rows.map((row) =>
      h('li', {}, h('button', {
        type: 'button',
        class: 'plain',
        onclick: () => {
          chosen = row;
          list.closest('dialog').close();
        },
      }, `${trackName(row)}  (${row.bpm?.toFixed(1) ?? '?'} BPM, ${row.key ?? '?'})`))));
  };
  search.addEventListener('input', find);
  const result = dialog(title, body, [{ label: 'Cancel', value: null }]);
  search.focus();
  find();
  return result.then(() => chosen);
}

export const trackName = (row) =>
  row.title ? (row.artist ? `${row.artist} - ${row.title}` : row.title) : row.file;
