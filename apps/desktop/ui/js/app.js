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

// Scanning and analysing run side by side; every other job runs alone. Rust enforces it too.
const running = new Map();
const beside = { scan: ['scan', 'alone'], analyze: ['alone'] };

export const isRunning = (kind) => running.has(kind);

function marks() {
  app.busy = running.values().next().value?.title ?? null;
  document.body.classList.toggle('busy', running.has('alone'));
  document.body.classList.toggle('scanning', running.has('scan'));
}

function jobText(p, kind) {
  const of = p.total ? `: ${p.done} of ${p.total}` : '';
  const note = p.message ? `${p.message.startsWith(',') ? '' : ' '}${p.message}` : '';
  const waiting = kind === 'analyze' && p.waiting ? `, ${p.waiting} waiting` : '';
  return `${p.step}${of}${note}${waiting}`;
}

/**
 * A long call with a progress bar. An analysis asked for while one runs waits in its queue; the
 * answer then says so.
 */
export async function job(title, cmd, args, { cancel = false, kind = 'alone', progress = null } = {}) {
  if (kind === 'analyze' && running.has(kind)) {
    const queued = await ask(cmd, args);
    if (queued?.queued) running.get(kind)?.waiting(queued.waiting);
    return queued;
  }
  const blocker = (beside[kind] ?? [...running.keys()]).find((k) => running.has(k));
  if (blocker) {
    message(`${running.get(blocker).title} is still running. Wait for it to end.`);
    return undefined;
  }
  const bar = h('progress', { 'aria-label': `${title} progress` });
  const text = h('span', { role: 'status' }, title);
  const button = h('button', { type: 'button', hidden: !cancel }, 'Cancel');
  const row = h('div', { class: 'job' }, text, bar, button);
  let last = { step: title, done: 0, total: 0, message: '', waiting: 0 };
  const show = () => {
    text.textContent = text.title = jobText(last, kind);
  };
  button.addEventListener('click', () => {
    button.disabled = true;
    text.textContent = 'Stopping...';
    call('cancel', { what: kind === 'alone' ? 'scan' : kind });
  });
  running.set(kind, {
    title,
    waiting: (n) => {
      last.waiting = n;
      if (!button.disabled) show();
    },
  });
  marks();
  $('jobs').append(row);
  try {
    return await call(cmd, args, (p) => {
      progress?.(p);
      if (button.disabled) return;
      last = p;
      show();
      if (p.total) {
        bar.max = p.total;
        bar.value = p.done;
      } else bar.removeAttribute('value');
    });
  } catch (error) {
    message(String(error));
    return undefined;
  } finally {
    running.delete(kind);
    marks();
    row.remove();
  }
}

export function dialog(title, body, buttons) {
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
  if (!done) return;
  await app.refresh(true);
  if (!done.offer_scan) return;
  const chosen = app.state.home;
  const yes = await confirm('Scan the master folder?', [
    `${chosen} holds music and the library is still empty.`,
    'Scanning only reads the files and notes what it finds.',
  ], 'Scan it');
  if (yes) await app.scanFolder(path);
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
