// Which key does what on the set builder screen, when nothing nearer took it.

const TEXT = 'input:not([type=checkbox]), select, textarea, [contenteditable]';

/**
 * 'search' closes the search box, 'clear' ends the selection, 'remove' takes the selected tracks out
 * of the set; null leaves the key to others. `open` is true while a menu or a dialog is up.
 */
export function setKey(e, { searching, selected, open }) {
  if (open || e.defaultPrevented || e.repeat || e.isComposing || e.target?.closest?.('.panel')) return null;
  if (e.key === 'Escape') return searching ? 'search' : selected ? 'clear' : null;
  const held = e.ctrlKey || e.altKey || e.metaKey || e.shiftKey;
  return e.key === 'Delete' && !held && selected && !e.target?.matches?.(TEXT) ? 'remove' : null;
}
