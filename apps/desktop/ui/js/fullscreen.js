// Full screen: F11 on every screen, the button in the left bar, and Escape when nothing else
// takes it. Rust asks the window for the state and says when it changes.

import { call, message } from './app.js';

/** F11 with a modifier is left to the window manager. */
export const f11 = (e) => e.key === 'F11' && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey;

/**
 * What a press of Escape does here: 'leave' full screen, close the open 'editor', or nothing
 * (null) because something else takes it. `open` is true while a menu or a dialog is up.
 */
export function escape(e, { on, open }) {
  if (!on || open || e.key !== 'Escape' || e.defaultPrevented || e.repeat || e.isComposing) return null;
  // A search field empties itself.
  if (e.target?.type === 'search' && e.target.value) return null;
  return e.target?.matches?.('.editor input, .editor select') ? 'editor' : 'leave';
}

/** Something is up that takes Escape itself, also a panel that has the focus or a learning control. */
const busy = (e) => Boolean(e.target?.closest?.('.panel') || document.querySelector('dialog[open], [role=menu], [data-midi].learning'));

function start() {
  const button = document.getElementById('full-screen');
  let on = false;
  let told = false;
  let taken = false;
  const show = (now) => {
    on = now;
    button.textContent = on ? 'Leave full screen' : 'Full screen';
    button.setAttribute('aria-pressed', String(on));
  };
  const ask = async (change) => {
    try {
      return await call('full_screen', { change });
    } catch (error) {
      message(String(error));
      return null;
    }
  };

  window.addEventListener('full-screen', (e) => {
    told = true;
    show(e.detail);
  });
  button.addEventListener('click', () => ask('toggle'));
  // Before the page: a menu keeps every key to itself.
  window.addEventListener('keydown', (e) => {
    // By the time the key has gone through the page, a panel it closed is not there any more.
    taken = busy(e);
    if (!f11(e)) return;
    e.preventDefault();
    if (!e.repeat) ask('toggle');
  }, true);
  // After the page: what takes Escape has had it by now.
  window.addEventListener('keydown', (e) => {
    const does = escape(e, { on, open: taken || busy(e) });
    if (!does) return;
    e.preventDefault();
    if (does === 'leave') ask('leave');
    else {
      e.target.blur();
      document.querySelector('.screen.library .scroll')?.focus();
    }
  });
  // The page may be loaded again while the window is full screen.
  ask(null).then((answer) => {
    if (answer && !told) show(answer.on);
  });
}

if (typeof document !== 'undefined') start();
