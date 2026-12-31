// A small fake page for the web UI's tests in node: the part of the DOM the page's scripts
// use, with events that bubble as the browser's do, and mount() to put an element of
// ui/index.html in it as the browser parses it. The same page tests/factory.test.cjs builds.
const assert = require("node:assert");

class Node {
  constructor() {
    this.parentNode = null;
  }
  remove() {
    const parent = this.parentNode;
    if (!parent) return;
    parent.childNodes.splice(parent.childNodes.indexOf(this), 1);
    this.parentNode = null;
  }
  replaceWith(...items) {
    const parent = this.parentNode;
    if (!parent) return;
    items = items.flatMap((item) => item.nodeType === 11 ? item.childNodes : [item]);
    const nodes = items.map((i) => (typeof i === "string" ? new Text(i) : i));
    for (const n of nodes) if (n !== this) n.remove();
    parent.childNodes.splice(parent.childNodes.indexOf(this), 1, ...nodes);
    this.parentNode = null;
    for (const n of nodes) n.parentNode = parent;
  }
  after(...items) {
    const parent = this.parentNode;
    if (!parent) return;
    const nodes = items.map((i) => (typeof i === "string" ? new Text(i) : i));
    for (const n of nodes) n.remove();
    parent.childNodes.splice(parent.childNodes.indexOf(this) + 1, 0, ...nodes);
    for (const n of nodes) n.parentNode = parent;
  }
}

class Text extends Node {
  constructor(data) {
    super();
    this.data = String(data);
  }
  get nodeType() {
    return 3;
  }
  get textContent() {
    return this.data;
  }
  set textContent(v) {
    this.data = String(v);
  }
}

const kebab = (s) => s.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

/// An element's style: its properties as plain fields (style.height), custom properties too
/// (setProperty("--x", v) sets style["--x"]).
class Style {
  setProperty(name, value) {
    this[name] = String(value);
  }
  removeProperty(name) {
    delete this[name];
  }
  getPropertyValue(name) {
    return this[name] ?? "";
  }
}

class Element extends Node {
  constructor(tag) {
    super();
    this.localName = tag.toLowerCase();
    if (this.localName === "template") Object.defineProperty(this, "content", { value: new DocumentFragment() });
    this.attrs = new Map();
    this.childNodes = [];
    this.listeners = {};
    this.style = new Style();
    this.dataset = new Proxy({}, {
      get: (_, k) => (typeof k === "string" ? this.getAttribute(`data-${kebab(k)}`) ?? undefined : undefined),
      set: (_, k, v) => {
        this.setAttribute(`data-${kebab(k)}`, v);
        return true;
      },
    });
  }
  getAttribute(k) {
    return this.attrs.has(k) ? this.attrs.get(k) : null;
  }
  setAttribute(k, v) {
    this.attrs.set(k, String(v));
  }
  removeAttribute(k) {
    this.attrs.delete(k);
  }
  hasAttribute(k) {
    return this.attrs.has(k);
  }
  get id() {
    return this.getAttribute("id") ?? "";
  }
  set id(v) {
    this.setAttribute("id", v);
  }
  get className() {
    return this.getAttribute("class") ?? "";
  }
  set className(v) {
    this.setAttribute("class", v);
  }
  get classList() {
    const toggle = (k, on) => {
      const classes = new Set(this.className.split(/\s+/).filter(Boolean));
      if (on) classes.add(k);
      else classes.delete(k);
      this.className = [...classes].join(" ");
    };
    return { toggle, add: (...names) => names.forEach((name) => toggle(name, true)) };
  }
  set tabIndex(n) {
    this.setAttribute("tabindex", n);
  }
  get children() {
    return this.childNodes.filter((c) => c instanceof Element);
  }
  get firstElementChild() {
    return this.children[0] ?? null;
  }
  get parentElement() {
    return this.parentNode instanceof Element ? this.parentNode : null;
  }
  get lastChild() {
    return this.childNodes.at(-1) ?? null;
  }
  getAttributeNames() {
    return [...this.attrs.keys()];
  }
  get nextElementSibling() {
    const siblings = this.parentNode?.children ?? [];
    return siblings[siblings.indexOf(this) + 1] ?? null;
  }
  get previousElementSibling() {
    const siblings = this.parentNode?.children ?? [];
    return siblings[siblings.indexOf(this) - 1] ?? null;
  }
  get textContent() {
    return this.childNodes.map((c) => c.textContent).join("");
  }
  set textContent(v) {
    this.replaceChildren(...(v === "" || v == null ? [] : [String(v)]));
  }
  get isConnected() {
    let top = this;
    while (top.parentNode) top = top.parentNode;
    return top === document;
  }
  get checked() {
    return this._checked ?? this.hasAttribute("checked");
  }
  set checked(v) {
    this._checked = Boolean(v);
  }
  get selected() {
    return this._selected ?? this.hasAttribute("selected");
  }
  set selected(v) {
    this._selected = Boolean(v);
  }
  get value() {
    if (this.localName === "select") {
      const options = this.querySelectorAll("option");
      return (options.find((o) => o.selected) ?? options[0])?.value ?? "";
    }
    if (this.localName === "option") return this.getAttribute("value") ?? this.textContent;
    if (this._value !== undefined) return this._value;
    return this.getAttribute("value") ?? (this.getAttribute("type") === "checkbox" ? "on" : "");
  }
  set value(v) {
    if (this.localName === "select") {
      for (const o of this.querySelectorAll("option")) o.selected = o.value === String(v);
    } else {
      this._value = String(v);
    }
  }
  append(...items) {
    for (const item of items) {
      if (item instanceof DocumentFragment) {
        this.append(...item.childNodes);
        continue;
      }
      // A browser would show null or undefined as text: a bug in the page.
      if (item === null || item === undefined) throw new Error(`append(${item}): the page would show "${item}"`);
      const node = typeof item === "string" ? new Text(item) : item;
      node.remove();
      node.parentNode = this;
      this.childNodes.push(node);
    }
  }
  replaceChildren(...items) {
    for (const c of this.childNodes) c.parentNode = null;
    this.childNodes = [];
    this.append(...items);
  }
  prepend(...items) {
    if (items.some((i) => i === null || i === undefined)) throw new Error("prepend(null): the page would show it");
    const nodes = items.map((i) => (typeof i === "string" ? new Text(i) : i));
    for (const n of nodes) n.remove();
    this.childNodes.unshift(...nodes);
    for (const n of nodes) n.parentNode = this;
  }
  get nodeType() {
    return 1;
  }
  // Joins the text beside other text into one, and drops empty text, as the browser's does.
  normalize() {
    const kept = [];
    for (const c of this.childNodes) {
      if (c instanceof Text) {
        if (!c.data) {
          c.parentNode = null;
          continue;
        }
        const prev = kept.at(-1);
        if (prev instanceof Text) {
          prev.data += c.data;
          c.parentNode = null;
          continue;
        }
      } else {
        c.normalize();
      }
      kept.push(c);
    }
    this.childNodes = kept;
  }
  contains(node) {
    for (let n = node; n; n = n.parentNode) if (n === this) return true;
    return false;
  }
  matches(selector) {
    return parseSelectors(selector).some((parts) => matchesComplex(this, parts));
  }
  closest(selector) {
    for (let n = this; n instanceof Element; n = n.parentNode) if (n.matches(selector)) return n;
    return null;
  }
  querySelectorAll(selector) {
    const list = parseSelectors(selector);
    const found = [];
    const walk = (n) => {
      for (const c of n.children) {
        if (list.some((parts) => matchesComplex(c, parts))) found.push(c);
        walk(c);
      }
    };
    walk(this);
    return found;
  }
  querySelector(selector) {
    // The first match in document order, without looking further, as a browser does.
    const list = parseSelectors(selector);
    const walk = (n) => {
      for (const c of n.children) {
        if (list.some((parts) => matchesComplex(c, parts))) return c;
        const found = walk(c);
        if (found) return found;
      }
      return null;
    };
    return walk(this);
  }
  addEventListener(type, fn, options) {
    const capture = options === true || Boolean(options?.capture);
    (this.listeners[type] ??= []).push({ fn, once: options?.once, capture });
  }
  removeEventListener(type, fn) {
    this.listeners[type] = (this.listeners[type] ??= []).filter((l) => l.fn !== fn);
  }
  // Calls the listeners as the page would: those added with { capture: true } from the top of
  // the page down to the target first, then the others, bubbling up; what they return is kept
  // on the event, so a test can wait for an async handler to end.
  dispatchEvent(event) {
    event.target ??= this;
    event.pending ??= [];
    const call = (n, capture) => {
      event.currentTarget = n;
      for (const { fn, once, capture: c } of n.listeners?.[event.type] ?? []) {
        if (Boolean(c) !== capture) continue;
        if (once) n.removeEventListener(event.type, fn);
        const result = fn.call(n, event);
        if (result && typeof result.then === "function") event.pending.push(result);
      }
    };
    const path = [];
    for (let n = this; n; n = n.parentNode) path.push(n);
    for (let i = path.length - 1; i >= 0 && !event.stopped; i -= 1) call(path[i], true);
    for (let n = this; n && !event.stopped; n = n.parentNode) {
      call(n, false);
      if (!["click", "submit", "change", "input", "keydown", "paste", "dragover", "dragleave", "drop"].includes(event.type)) break;
    }
    return !event.defaultPrevented;
  }
  // A click as the browser's own click() makes one: a file input's opens its picker, which a
  // test plays by setting its `files` and firing change.
  click() {
    return this.dispatchEvent(newEvent("click"));
  }
  // A plain focus() may scroll the page to its element, noted as `document.scrolledTo`; one with
  // `preventScroll` never does.
  focus(options) {
    document.activeElement = this;
    if (!options?.preventScroll) document.scrolledTo = this;
  }
  showModal() {
    this.setAttribute("open", "");
  }
  close() {
    this.removeAttribute("open");
    this.dispatchEvent(newEvent("close"));
  }
  // The Popover API (ui/menu.js's menus): shown and hidden with their beforetoggle and toggle
  // events, matching :popover-open while shown. A test opens a menu with showPopover(), as its
  // button's popovertarget does in the browser; hidden, the focus goes back to what had it as it
  // showed, when it was in the menu, as the browser's does.
  showPopover() {
    if (this.popoverOpen) return;
    this.dispatchEvent(Object.assign(newEvent("beforetoggle"), { oldState: "closed", newState: "open" }));
    this.popoverOpen = true;
    this.focusedBefore = document.activeElement;
    this.dispatchEvent(Object.assign(newEvent("toggle"), { oldState: "closed", newState: "open" }));
  }
  hidePopover() {
    if (!this.popoverOpen) return;
    this.dispatchEvent(Object.assign(newEvent("beforetoggle"), { oldState: "open", newState: "closed" }));
    this.popoverOpen = false;
    if (this.contains(document.activeElement)) this.focusedBefore?.focus();
    this.dispatchEvent(Object.assign(newEvent("toggle"), { oldState: "open", newState: "closed" }));
  }
  // Nothing is laid out: every box is empty, at the page's corner.
  getBoundingClientRect() {
    return { x: 0, y: 0, left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
  }
}

// A template's parsed children belong to a detached fragment, not the template element.
class DocumentFragment extends Element {
  constructor() {
    super("#document-fragment");
  }
  get nodeType() {
    return 11;
  }
}

for (const k of ["hidden", "disabled", "open"]) {
  Object.defineProperty(Element.prototype, k, {
    get() {
      return this.hasAttribute(k);
    },
    set(v) {
      if (v) this.setAttribute(k, "");
      else this.removeAttribute(k);
    },
  });
}

// Selectors: lists of compounds (tag, #id, .class, [attr], [attr=v], [attr="v"], [attr^=v],
// :checked, :popover-open, :not(...)) joined by descendant combinators.
function splitTop(s, comma) {
  const parts = [];
  let depth = 0;
  let quote = null;
  let part = "";
  for (const ch of s) {
    if (quote) {
      part += ch;
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") quote = ch;
    else if (ch === "[" || ch === "(") depth += 1;
    else if (ch === "]" || ch === ")") depth -= 1;
    if (depth === 0 && (comma ? ch === "," : /\s/.test(ch))) {
      if (part.trim()) parts.push(part.trim());
      part = "";
      continue;
    }
    part += ch;
  }
  if (part.trim()) parts.push(part.trim());
  return parts;
}

function parseCompound(s) {
  const c = { tag: null, id: null, classes: [], attrs: [], checked: false, popoverOpen: false, not: [] };
  let i = s.startsWith("*") ? 1 : 0;
  const name = () => {
    const m = /^[\w-]+/.exec(s.slice(i));
    if (!m) throw new Error(`the fake page can't read the selector ${s}`);
    i += m[0].length;
    return m[0];
  };
  while (i < s.length) {
    if (s[i] === "#") {
      i += 1;
      c.id = name();
    } else if (s[i] === ".") {
      i += 1;
      c.classes.push(name());
    } else if (s[i] === "[") {
      const end = s.indexOf("]", i);
      const body = s.slice(i + 1, end);
      const eq = body.indexOf("=");
      // [attr^=v] matches a value that starts with v.
      const prefix = eq > 0 && body[eq - 1] === "^";
      const key = body.slice(0, prefix ? eq - 1 : eq).trim();
      c.attrs.push(eq < 0 ? [body.trim(), null] : [key, body.slice(eq + 1).trim().replace(/^(["'])(.*)\1$/, "$2"), prefix]);
      i = end + 1;
    } else if (s.startsWith(":checked", i)) {
      c.checked = true;
      i += ":checked".length;
    } else if (s.startsWith(":popover-open", i)) {
      c.popoverOpen = true;
      i += ":popover-open".length;
    } else if (s.startsWith(":not(", i)) {
      const end = s.indexOf(")", i);
      c.not.push(parseCompound(s.slice(i + ":not(".length, end)));
      i = end + 1;
    } else {
      c.tag = name().toLowerCase();
    }
  }
  return c;
}

function parseSelectors(selector) {
  return splitTop(selector, true).map((complex) => splitTop(complex, false).map((part) => {
    if (part === ">" || part === "+" || part === "~") throw new Error(`the fake page can't read the selector ${selector}`);
    return parseCompound(part);
  }));
}

function matchesCompound(n, c) {
  if (!(n instanceof Element)) return false;
  if (c.tag && n.localName !== c.tag) return false;
  if (c.id && n.getAttribute("id") !== c.id) return false;
  if (c.checked && !n.checked) return false;
  if (c.popoverOpen && !n.popoverOpen) return false;
  if (c.classes.length) {
    const classes = n.className.split(/\s+/);
    if (c.classes.some((k) => !classes.includes(k))) return false;
  }
  if (c.attrs.some(([k, v, prefix]) => !n.hasAttribute(k)
    || (v !== null && (prefix ? !n.getAttribute(k).startsWith(v) : n.getAttribute(k) !== v)))) return false;
  return !c.not.some((x) => matchesCompound(n, x));
}

function matchesComplex(n, parts) {
  if (!matchesCompound(n, parts[parts.length - 1])) return false;
  let i = parts.length - 2;
  for (let up = n.parentNode; i >= 0 && up instanceof Element; up = up.parentNode) {
    if (matchesCompound(up, parts[i])) i -= 1;
  }
  return i < 0;
}

function newEvent(type) {
  return {
    type,
    defaultPrevented: false,
    preventDefault() {
      this.defaultPrevented = true;
    },
    stopPropagation() {
      this.stopped = true;
    },
  };
}

const html = new Element("html");
const body = new Element("body");
html.append(body);
const document = {
  documentElement: html,
  body,
  activeElement: body,
  createElement: (tag) => new Element(tag),
  createElementNS: (_, tag) => new Element(tag),
  createTextNode: (data) => new Text(data),
  getElementsByTagName(tag) {
    const name = tag.toLowerCase();
    const found = [];
    const walk = (node) => {
      if (name === "*" || node.localName === name) found.push(node);
      for (const child of node.children) walk(child);
    };
    walk(html);
    return found;
  },
  querySelector: (s) => html.querySelector(s),
  querySelectorAll: (s) => html.querySelectorAll(s),
  getElementById(id) {
    const walk = (n) => {
      for (const c of n.children) {
        if (c.getAttribute("id") === id) return c;
        const found = walk(c);
        if (found) return found;
      }
      return null;
    };
    return walk(html);
  },
};
html.parentNode = document;
const $ = (s) => document.querySelector(s);

/// Fires `type` on `node` and waits for its handlers to end.
async function fire(node, type, attrs) {
  const event = Object.assign(newEvent(type), attrs);
  node.dispatchEvent(event);
  await Promise.all(event.pending);
  return event;
}

/// Gives the page's elements the browser's popovers (ui/menu.js's menus): showPopover and
/// hidePopover, each firing beforetoggle and toggle with its newState, and where a menu is
/// placed (getBoundingClientRect, all zero). A click on a button's popovertarget doesn't open
/// it: a test opens it with showPopover, as the browser would.
function installPopovers() {
  const toggle = (node, newState) => {
    for (const type of ["beforetoggle", "toggle"]) node.dispatchEvent(Object.assign(newEvent(type), { newState }));
  };
  Object.assign(Element.prototype, {
    showPopover() {
      if (this.hasAttribute("data-popover-open")) return;
      this.setAttribute("data-popover-open", "");
      toggle(this, "open");
    },
    hidePopover() {
      if (!this.hasAttribute("data-popover-open")) return;
      this.removeAttribute("data-popover-open");
      toggle(this, "closed");
    },
    getBoundingClientRect() {
      return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
    },
  });
}

/// Mounts the first `<tag attr...>` of `index` (ui/index.html). Mounting a single dialog
/// gives a component test its ready-to-use fields. A page (or a dialog with ready: false)
/// starts with template contents detached, as in the browser.
function mount(index, tag, attr, { ready = tag === "dialog" } = {}) {
  const start = index.indexOf(`<${tag} ${attr}`);
  // Its own closing tag: the one that ends as many of its tag as began, nested ones too.
  const tags = new RegExp(`<(/?)${tag}(?=[\\s>])`, "g");
  tags.lastIndex = start;
  let depth = 0;
  let end = -1;
  for (let m; start >= 0 && (m = tags.exec(index));) {
    depth += m[1] ? -1 : 1;
    if (depth === 0) {
      end = m.index;
      break;
    }
  }
  const close = `</${tag}>`;
  assert.ok(start >= 0 && end > start, `missing ${tag} ${attr} in index.html`);
  const parents = [body];
  for (const part of index.slice(start, end + close.length).match(/<[^>]+>|[^<]+/g)) {
    const parent = parents.at(-1).content ?? parents.at(-1);
    if (!part.startsWith("<")) {
      parent.append(part);
      continue;
    }
    if (part.startsWith("<!")) continue;
    if (part.startsWith("</")) {
      assert.equal(parents.pop().localName, part.slice(2, -1));
      continue;
    }
    const [, name, attrs] = /^<([a-z0-9-]+)(.*)>$/s.exec(part);
    const node = new Element(name);
    for (const [, key, value] of attrs.matchAll(/([a-zA-Z0-9_:-]+)(?:="([^"]*)")?/g)) node.setAttribute(key, value ?? "");
    parent.append(node);
    if (!["br", "hr", "img", "input", "link", "meta", "wbr"].includes(name) && !part.endsWith("/>")) parents.push(node);
  }
  assert.deepEqual(parents, [body]);
  if (ready) {
    const template = body.lastChild.firstElementChild;
    if (template?.localName === "template") template.replaceWith(template.content);
  }
}

/// For tests of individual cards that don't run the Settings router.
function mountSettings(index) {
  mount(index, "section", 'class="settings-page" id="settings"');
  const template = $("#settings-template");
  template.replaceWith(template.content);
}

module.exports = { Node, Text, Element, document, body, $, fire, newEvent, mount, mountSettings, installPopovers };
