// A small window next to the button that opened it. The page behind stays usable.

import { h } from './dom.js';

let open = null;

/** Opens it, or closes it when this button has opened it. Gives false when it closed. */
export function togglePanel(button, title, body, onclose = () => {}) {
  const again = open?.button === button;
  open?.shut();
  if (again) return false;
  const box = h('section', { class: 'panel', role: 'dialog', 'aria-label': title, tabindex: '-1' },
    h('div', { class: 'panel-head' }, h('h2', {}, title),
      h('button', { type: 'button', class: 'plain', onclick: () => shut(true) }, 'Close')),
    body);
  const place = () => {
    const at = button.getBoundingClientRect();
    const [w, tall] = [box.offsetWidth, box.offsetHeight];
    const top = at.top > innerHeight / 2 ? at.top - tall - 6 : at.bottom + 6;
    box.style.left = `${Math.max(6, Math.min(at.left, innerWidth - w - 6))}px`;
    box.style.top = `${Math.max(6, Math.min(top, innerHeight - tall - 6))}px`;
  };
  // Not for a question that this panel asks.
  const outside = (e) => {
    if (!box.contains(e.target) && !button.contains(e.target) && !e.target.closest?.('dialog, .menu')) shut(false);
  };
  const key = (e) => {
    if (e.key === 'Escape' && !document.querySelector('dialog')) shut(true);
  };
  const size = new ResizeObserver(place);
  function shut(back) {
    open = null;
    size.disconnect();
    document.removeEventListener('pointerdown', outside, true);
    removeEventListener('resize', place);
    box.remove();
    button.setAttribute('aria-expanded', 'false');
    if (back) button.focus();
    onclose();
  }
  open = { button, shut: () => shut(false) };
  button.setAttribute('aria-expanded', 'true');
  document.addEventListener('pointerdown', outside, true);
  addEventListener('resize', place);
  box.addEventListener('keydown', key);
  document.body.append(box);
  size.observe(box);
  place();
  box.focus();
  return true;
}
