// The questions before an analysis: which tracks, and what tempo to expect.

import { ask, dialog } from './app.js';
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
