// Just enough of a page to run its modules without a browser. What is drawn is thrown away.

class Style {
  setProperty() {}
}
const context = new Proxy({}, { get: (_, name) => (name === 'createImageData' ? (w, t) => ({ data: new Uint8ClampedArray(4 * w * t) }) : () => {}), set: () => true });

globalThis.Node = class extends EventTarget {
  children = [];
  childNodes = this.children;
  parentNode = null;
  attributes = new Map();
  style = new Style();
  dataset = {};
  hidden = false;
  scrollTop = 0;
  clientWidth = 800;
  clientHeight = 400;
  words = '';
  #classes = new Set();
  classList = {
    add: (name) => this.#classes.add(name),
    remove: (name) => this.#classes.delete(name),
    contains: (name) => this.#classes.has(name),
    toggle: (name, on = !this.#classes.has(name)) => (on ? this.#classes.add(name) : this.#classes.delete(name)),
  };
  // Node forgets that `true` means capture when a listener is taken away.
  removeEventListener(type, listener, options) {
    super.removeEventListener(type, listener, typeof options === 'boolean' ? { capture: options } : options);
  }
  get isConnected() {
    return this === document.body || Boolean(this.parentNode?.isConnected);
  }
  get firstChild() {
    return this.children[0] ?? null;
  }
  get lastChild() {
    return this.children.at(-1) ?? null;
  }
  get childElementCount() {
    return this.children.length;
  }
  get textContent() {
    return this.words + this.children.map((c) => c.textContent).join('');
  }
  set textContent(text) {
    this.replaceChildren();
    this.words = String(text);
  }
  append(...more) {
    for (const child of more) {
      child.remove();
      child.parentNode = this;
      this.children.push(child);
    }
  }
  replaceChildren(...more) {
    [...this.children].forEach((c) => c.remove());
    this.append(...more);
  }
  remove() {
    this.parentNode?.children.splice(this.parentNode.children.indexOf(this), 1);
    this.parentNode = null;
  }
  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }
  removeAttribute(name) {
    this.attributes.delete(name);
  }
  getAttribute(name) {
    return this.attributes.get(name) ?? null;
  }
  getBoundingClientRect() {
    return { left: 0, top: 0, bottom: 0, right: 0, width: 0, height: 0 };
  }
  contains(other) {
    return other === this || this.children.some((c) => c.contains(other));
  }
  /** By tag name only; anything else is not found. */
  closest(tag) {
    for (let at = this; at; at = at.parentNode) if (at.tagName === tag.toUpperCase()) return at;
    return null;
  }
  querySelector() {
    return null;
  }
  querySelectorAll() {
    return [];
  }
  matches() {
    return false;
  }
  focus() {}
  showModal() {}
  close() {
    this.dispatchEvent(new Event('close'));
  }
  getContext() {
    return context;
  }
  /** All parts with this class, for the tests. */
  all(name) {
    const own = (this.getAttribute('class') ?? '').split(' ').includes(name) ? [this] : [];
    return own.concat(this.children.flatMap((c) => c.all(name)));
  }
};

const named = new Map();
const make = (tag) => Object.assign(new Node(), { tagName: tag.toUpperCase() }, tag === 'input' ? { value: '' } : {});
globalThis.document = Object.assign(new Node(), {
  body: new Node(),
  hidden: false,
  activeElement: null,
  createElement: make,
  createElementNS: (_, tag) => make(tag),
  createTextNode: (text) => Object.assign(new Node(), { words: text }),
  getElementById(id) {
    if (!named.has(id)) {
      named.set(id, new Node());
      document.body.append(named.get(id));
    }
    return named.get(id);
  },
});
globalThis.window = globalThis;
globalThis.devicePixelRatio = 1;
globalThis.addEventListener = globalThis.removeEventListener = () => {};
globalThis.localStorage ??= { getItem: () => null, setItem() {}, removeItem() {} };
globalThis.CSS = { escape: (s) => s };
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};

/** `answer(cmd, args)` stands in for Rust. */
export function rust(answer) {
  globalThis.__TAURI__ = {
    core: {
      Channel: class {},
      invoke: async (_, { cmd, args }) => answer(cmd, args),
    },
  };
}
