// The analysis: the questions before it, running it, and which tracks it still works on.

import { ask, dialog, isRunning, job, message } from './app.js';
import { count, h } from './dom.js';

const PRESETS = [
  ['Any', 80, 200], ['House', 118, 130], ['Techno', 128, 145], ['Hard techno', 145, 165],
  ['Hardcore', 160, 200], ['Drum and bass', 165, 180],
];

// Kept until the window closes.
let range = [80, 200];

/** For the given tracks, or (without ids) for new ones or a folder. Gives the request, or null. */
export async function analyseDialog(ids = null) {
  const choices = ids ? null : await ask('analysis_choices');
  if (!ids && !choices) return null;

  const tempo = (value, label) => h('input', { type: 'number', min: '20', max: '400', step: '1', value, 'aria-label': label });
  const from = tempo(range[0], 'Expected BPM from');
  const to = tempo(range[1], 'Expected BPM to');
  const wrong = h('p', { class: 'warn', role: 'status' });
  const presets = h('div', { class: 'row' }, PRESETS.map(([name, a, b]) => h('button', {
    type: 'button',
    onclick: () => {
      from.value = a;
      to.value = b;
      check();
    },
  }, `${name} ${a}-${b}`)));

  const which = h('select', {});
  const again = h('input', { type: 'checkbox' });
  const folders = () => {
    const chosen = which.value;
    const tracks = (f) => (again.checked ? count(f.all, 'track') : `${f.new} new of ${f.all}`);
    which.replaceChildren(
      h('option', { value: '' }, again.checked ? `All tracks (${choices.all})` : `All new tracks (${choices.new})`),
      ...choices.folders.map((f) => h('option', { value: f.id }, `${f.path} (${tracks(f)})`)));
    which.value = chosen;
  };
  if (choices) {
    folders();
    again.addEventListener('change', folders);
  }

  const valid = () => Number(from.value) >= 20 && Number(from.value) < Number(to.value) && Number(to.value) <= 400;
  const body = h('div', {},
    choices ? h('label', { class: 'field' }, 'Which tracks', which) : h('p', {}, `${count(ids.length, 'track')} chosen, analysed again.`),
    h('div', { class: 'row' }, h('span', {}, 'Expected BPM from'), from, h('span', {}, 'to'), to),
    presets,
    wrong,
    h('p', { class: 'hint' }, 'A tempo outside the range is kept and marked to check.'),
    choices ? h('label', { class: 'check' }, again, 'Also analyse tracks again that already have a result') : null,
    h('p', { class: 'hint' }, 'What you set by hand stays.'));

  const result = dialog('Analyse BPM, key and waveform', body, [
    { label: 'Cancel', value: null },
    {
      label: 'Analyse',
      class: 'primary',
      value: () => {
        range = [Number(from.value), Number(to.value)];
        const chosen = choices
          ? { all: again.checked, folder: which.value ? Number(which.value) : null }
          : { ids };
        return { ...chosen, from: range[0], to: range[1] };
      },
    },
  ]);
  const go = [...document.querySelectorAll('dialog button.primary')].at(-1);
  function check() {
    go.disabled = !valid();
    wrong.textContent = valid() ? '' : 'Give two tempos from 20 to 400, the lower one first.';
  }
  for (const input of [from, to]) {
    input.addEventListener('input', check);
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && valid()) go.click();
    });
  }
  check();
  (choices ? which : from).focus();
  return result;
}

/** Told what an analysis finds, when the Library is open. */
export const listener = { row: () => {}, ended: async () => {} };
const watchers = new Set();
/** Also told: {} when something changed, { row: id } for a finished track, { ended, cancelled } at the end. */
export const watch = (tell) => watchers.add(tell);
const tell = (what = {}) => watchers.forEach((watcher) => watcher(what));

// The requests of the running analysis in their order. The last `waiting` of them have not started.
let requests = [];
let waiting = 0;

/** Whether a request takes the track. Which tracks lie in a folder the page does not know. */
export const covers = (request, id, analysed) =>
  (request.ids ? request.ids.includes(id) : request.folder === null && (request.all || !analysed));

/** 'running', 'waiting' or null: what the analysis still has to do with this track. */
export function analysisOf(id, analysed) {
  const now = requests.length - 1 - waiting;
  const at = requests.findIndex((r, i) => i >= now && covers(r, id, analysed) && !r.done.has(id));
  return at < 0 ? null : at === now ? 'running' : 'waiting';
}

/** Runs the request, or puts it behind the analysis that runs. */
export async function analyse(request) {
  if (!request) return;
  const entry = { ...request, done: new Set() };
  const queued = isRunning('analyze');
  requests.push(entry);
  if (queued) waiting++;
  tell();
  const done = await job('Analysing', 'analyze', request, {
    cancel: true,
    kind: 'analyze',
    progress: (p) => {
      waiting = p.waiting ?? 0;
      if (p.row) {
        requests[requests.length - 1 - waiting]?.done.add(p.row.id);
        listener.row(p.row);
      }
      tell({ row: p.row?.id });
    },
  });
  // A queued request is part of the running job and ends with it.
  if (done?.queued) {
    waiting = done.waiting;
    return void tell();
  }
  if (!done && queued) {
    requests = requests.filter((r) => r !== entry);
    waiting = Math.max(0, waiting - 1);
    return void tell();
  }
  const ran = requests;
  requests = [];
  waiting = 0;
  if (done) {
    await listener.ended();
    const why = done.failed.slice(0, 8).map((f) => `${f.file}: ${f.why}`);
    message([`${done.done} of ${done.total} analysed, ${done.failed.length} failed.${done.cancelled ? ' Stopped.' : ''}`, ...why].join('\n'), 'note');
  }
  tell({ ended: ran, cancelled: !done || done.cancelled });
}
