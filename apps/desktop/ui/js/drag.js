// Dragging into the list of the set, with pointer events: HTML drag is not there in the window.

import { h } from './dom.js';
import { pull, target } from './order.js';

/** A hand that shakes is no drag. */
const MOVED = 5;

/**
 * Starts at a pointerdown on `handle`. `rows()` gives the rows with their edges, `onto` says that a row
 * can be replaced. `drop({ gap } or { row })` is called once, and not after Escape.
 */
export function drag(e, handle, { label, list, scroller, rows, onto = false, drop }) {
  if (e.button !== 0) return;
  const start = { x: e.clientX, y: e.clientY };
  let now = start;
  let goal = null;
  let ghost = null;
  let line = null;
  let timer = null;

  const still = (event) => event.preventDefault();
  const clear = () => rows().forEach((r) => r.el.classList.remove('drop'));
  function look() {
    const all = rows();
    const box = list.getBoundingClientRect();
    clear();
    ghost.style.left = `${now.x + 14}px`;
    ghost.style.top = `${now.y + 10}px`;
    // Far beside the list means nowhere.
    goal = now.x < box.left - 60 || now.x > box.right + 60 || !all.length ? null : target(all, now.y, onto);
    line.hidden = goal?.gap === undefined;
    if (goal?.row !== undefined) all[goal.row].el.classList.add('drop');
    if (line.hidden) return;
    const y = goal.gap < all.length ? all[goal.gap].top - 3 : all.at(-1).bottom + 1;
    line.style.left = `${box.left}px`;
    line.style.width = `${box.width}px`;
    line.style.top = `${y}px`;
  }
  function tick() {
    const view = scroller.getBoundingClientRect();
    const by = pull(now.y, view.top, view.bottom);
    if (!by) return;
    scroller.scrollTop += by;
    look();
  }
  function move(event) {
    now = { x: event.clientX, y: event.clientY };
    if (!ghost) {
      if (Math.hypot(now.x - start.x, now.y - start.y) < MOVED) return;
      ghost = h('div', { class: 'ghost' }, label);
      line = h('div', { class: 'dropline' });
      document.body.append(line, ghost);
      document.body.classList.add('dragging');
      timer = setInterval(tick, 30);
    }
    look();
  }
  function end(done, held = false) {
    handle.removeEventListener('pointermove', move);
    handle.removeEventListener('pointerup', up);
    handle.removeEventListener('pointercancel', cancel);
    handle.removeEventListener('lostpointercapture', cancel);
    document.removeEventListener('keydown', key, true);
    document.removeEventListener('selectstart', still);
    if (!ghost) return;
    clearInterval(timer);
    clear();
    ghost.remove();
    line.remove();
    document.body.classList.remove('dragging');
    // Letting go is no press of the button the drag began on.
    const quiet = (event) => {
      event.stopPropagation();
      event.preventDefault();
    };
    const loud = () => {
      handle.removeEventListener('click', quiet, true);
      document.removeEventListener('pointerup', soon, true);
      document.removeEventListener('pointerdown', loud, true);
    };
    const soon = () => setTimeout(loud, 0);
    handle.addEventListener('click', quiet, true);
    // After Escape the button is still down, for as long as the hand likes.
    if (held) {
      document.addEventListener('pointerup', soon, true);
      document.addEventListener('pointerdown', loud, true);
    } else soon();
    if (done && goal) drop(goal);
  }
  const up = (event) => {
    if (ghost) move(event);
    end(true);
  };
  const cancel = () => end(false);
  const key = (event) => {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    event.stopPropagation();
    end(false, true);
  };
  handle.addEventListener('pointermove', move);
  handle.addEventListener('pointerup', up);
  handle.addEventListener('pointercancel', cancel);
  handle.addEventListener('lostpointercapture', cancel);
  document.addEventListener('keydown', key, true);
  document.addEventListener('selectstart', still);
  handle.setPointerCapture(e.pointerId);
}
