// A menu at a point, moved through with the arrows. Focus goes back to where it came from.

import { h } from './dom.js';

let close = null;

/** `items` are [label, action] pairs. `up`: above the point, where no tooltip covers it. */
export function openMenu(label, items, { x, y, up = false }, back) {
  close?.();
  const buttons = items.map(([text, action]) => h('button', {
    type: 'button',
    class: 'plain',
    role: 'menuitem',
    tabindex: '-1',
    onclick: () => {
      shut();
      action();
    },
  }, text));
  const menu = h('div', { class: 'menu', role: 'menu', 'aria-label': label }, buttons);
  const outside = (e) => {
    if (!menu.contains(e.target)) shut(false);
  };
  function shut(restore = true) {
    close = null;
    document.removeEventListener('pointerdown', outside, true);
    menu.remove();
    if (restore) back()?.focus();
  }
  menu.addEventListener('keydown', (e) => {
    const at = buttons.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: buttons.length - 1 }[e.key];
    e.stopPropagation();
    if (to !== undefined) buttons[(to + buttons.length) % buttons.length].focus();
    else if (e.key === 'Escape' || e.key === 'Tab') shut();
    else return;
    e.preventDefault();
  });
  menu.addEventListener('contextmenu', (e) => e.preventDefault());
  document.addEventListener('pointerdown', outside, true);
  document.body.append(menu);
  menu.style.left = `${Math.max(0, Math.min(x, window.innerWidth - menu.offsetWidth - 4))}px`;
  menu.style.top = `${Math.max(0, Math.min(up ? y - menu.offsetHeight : y, window.innerHeight - menu.offsetHeight - 4))}px`;
  close = () => shut(false);
  buttons[0].focus();
}
