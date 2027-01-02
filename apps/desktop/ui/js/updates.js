// The version in the left bar, and the window about new ones. Rust decides what may be installed and
// when; everything that comes from a release is shown as plain text.

import { call, dialog, message } from './app.js';
import { h } from './dom.js';
import { bringSet, keepSet } from './sets.js';

const bar = document.getElementById('about');
/** The last answer of Rust. */
let seen = null;
/** What the window shows: { name, ...what belongs to it }. */
let step = { name: 'idle' };
/** The open window. */
let open = null;

const megabytes = (bytes) => `${Math.ceil(bytes / 1e6)} MB`;
const RUNS = ['loading', 'installing'];

function drawBar() {
  bar.hidden = !seen;
  if (!seen) return;
  bar.textContent = seen.installed ? `Restart for version ${seen.installed}` : seen.newer ? `Version ${seen.newer} is available` : `Version ${seen.version}`;
  bar.classList.toggle('newer', Boolean(seen.installed || seen.newer));
}

function show(next) {
  step = next;
  drawBar();
  open?.draw();
}

/** A request whose answer is the view. An error becomes the result shown in the window. */
async function look(cmd, args) {
  show({ name: 'checking' });
  try {
    seen = await call(cmd, args);
    show({ name: 'idle', checked: true });
  } catch (error) {
    show({ name: 'idle', error: String(error) });
  }
}

async function finish(work) {
  try {
    const done = await work();
    if (done.restarts) return show({ name: 'restarting' });
    seen = await call('update');
    if (done.waits) return show({ name: 'idle', error: done.waits });
    if (done.saved) return show({ name: 'saved', ...done });
    return show({ name: 'idle' });
  } catch (error) {
    return show({ name: 'idle', error: String(error) });
  }
}

const install = () => {
  show({ name: 'loading', done: 0, total: seen.offer.bytes });
  return finish(() => call('update_install', { version: seen.offer.version, set: keepSet() }, (p) => {
    if (p.step === 'Installing') show({ name: 'installing' });
    else if (step.name === 'loading') open?.progress(p.done, p.total);
  }));
};
const restart = () => finish(() => call('update_restart', { set: keepSet() }));

async function page() {
  try {
    await call('update_page');
  } catch (error) {
    show({ ...step, error: String(error) });
  }
}

const button = (label, onclick, more = {}) => h('button', { type: 'button', onclick, ...more }, label);
const news = (notes) => (notes ? [h('h3', {}, 'What is new'), h('pre', { class: 'notes', tabindex: '0' }, notes)] : []);

/** The parts of the window for the current step, and its buttons. */
function content(close) {
  const { offer } = seen;
  const error = step.error ? h('p', { class: 'warnbox', role: 'alert' }, step.error) : null;
  if (step.name === 'checking') return [[h('p', { role: 'status' }, 'Checking...')], [button('Close', close)]];
  if (step.name === 'loading') {
    const bar = h('progress', { 'aria-label': 'Download', max: step.total, value: 0 });
    const text = h('p', { class: 'num' }, `0 of ${megabytes(step.total)}`);
    open.progress = (done, total) => {
      Object.assign(bar, { max: total, value: done });
      text.textContent = `${Math.floor(done / 1e6)} of ${megabytes(total)}`;
    };
    const cancel = button('Cancel', () => {
      cancel.disabled = true;
      call('update_cancel');
    });
    return [[h('p', { role: 'status' }, `Downloading version ${offer.version}. dj-organizer restarts afterwards.`), bar, text], [cancel]];
  }
  if (step.name === 'installing') {
    return [[h('p', { role: 'status' }, seen.password ? 'Installing. Type your password when the system asks for it.' : 'Installing.')], []];
  }
  if (step.name === 'restarting') return [[h('p', { role: 'status' }, 'Everything is saved. The new version is starting.')], []];
  if (step.name === 'saved') {
    return [[
      h('p', { class: 'warnbox', role: 'alert' }, step.why),
      h('p', {}, 'The new version is downloaded and checked. It is here:'),
      h('p', { class: 'path' }, step.saved),
      step.command ? [h('p', {}, 'Open it to install it, or type this in a terminal in that folder:'), h('pre', { class: 'notes' }, step.command)] : null,
    ], [button('Close', close), button('Try again', install)]];
  }
  if (seen.installed) {
    return [[error, h('p', {}, `Version ${seen.installed} is ready. It starts when dj-organizer restarts.`)],
      [button('Later', close), button('Restart now', restart, { class: 'primary' })]];
  }
  if (offer) {
    const text = [error, h('p', {}, `Version ${offer.version} is available. You have ${seen.version}.`), news(offer.notes)];
    if (offer.why_not) {
      return [[text, h('p', {}, offer.why_not), h('p', { class: 'path' }, seen.page)],
        [button('Later', close), button('Open the release page', page, { class: 'primary' })]];
    }
    return [[text,
      h('p', {}, `${megabytes(offer.bytes)} are downloaded, then dj-organizer restarts. Your settings, cues and the open set are kept.`),
      seen.password ? h('p', {}, 'The system asks for your password.') : null],
    [button('Later', close), button('Update', install, { class: 'primary' })]];
  }
  return [[error, step.checked && !error ? h('p', { role: 'status' }, 'You have the newest version.') : null],
    [button('Close', close), seen.on ? button('Check for updates', () => look('update_check', {}), { class: 'primary' }) : null]];
}

function choice() {
  const box = h('input', { type: 'checkbox', checked: seen.auto, onchange: async () => {
    try {
      seen = await call('update_auto', { on: box.checked });
    } catch (error) {
      box.checked = !box.checked;
      show({ ...step, error: String(error) });
    }
  } });
  return [h('label', { class: 'check' }, box, 'Check for new versions automatically'),
    h('p', { class: 'hint' }, 'At the start, at most once a day, dj-organizer asks GitHub for the newest version. It sends nothing about you or your music.')];
}

export function about() {
  if (open) return;
  const back = document.activeElement;
  const body = h('div', {});
  const foot = h('div', { class: 'row end' });
  const box = h('dialog', { 'aria-label': 'About dj-organizer', class: 'about-box' },
    h('h2', {}, `dj-organizer ${seen.version}`), body, foot);
  const close = () => box.close();
  // Nothing else can be done while it runs: it ends with a restart.
  box.addEventListener('cancel', (e) => {
    if (RUNS.includes(step.name) || step.name === 'restarting') e.preventDefault();
  });
  box.addEventListener('close', () => {
    open = null;
    box.remove();
    if (!RUNS.includes(step.name) && step.name !== 'checking') step = { name: 'idle' };
    back?.focus?.();
  });
  open = {
    progress: () => {},
    draw: () => {
      const [parts, buttons] = content(close);
      const quiet = ['idle', 'checking'].includes(step.name) && seen.on;
      body.replaceChildren(h('div', {}, parts), h('div', {}, quiet ? choice() : null));
      foot.replaceChildren(...buttons.filter(Boolean));
      foot.lastChild?.focus();
    },
  };
  open.draw();
  document.body.append(box);
  box.showModal();
  foot.lastChild?.focus();
  // Only the number is known from an earlier start.
  if (seen.newer && !seen.offer && !seen.installed) look('update_check', {});
}

/** At the start, once the state is known. */
export async function startUpdates() {
  try {
    seen = await call('update');
  } catch {
    return;
  }
  drawBar();
  const back = bringSet(await call('kept_set').catch(() => null));
  const told = seen.news;
  if (told) await call('update_seen');
  if (told?.updated) {
    dialog(`dj-organizer is now version ${seen.version}`, h('div', {}, news(told.notes),
      back ? h('p', {}, 'The set you had open is in the Set builder.') : null), [{ label: 'OK', value: true, class: 'primary' }]);
  } else if (told) message(`Version ${told.version} was not installed. This is still ${seen.version}. Click the version on the left to try again.`);
  if (!seen.on) return;
  try {
    seen = await call('update_check', { daily: true });
    // An answer that comes while the window is open does not disturb it.
    drawBar();
    if (step.name === 'idle') open?.draw();
  } catch (error) {
    message(String(error));
  }
}

bar.addEventListener('click', about);
