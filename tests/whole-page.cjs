// The whole web UI page for the node tests (tests/*.test.cjs) that need all of it, as a browser
// loads it: ui/index.html with every script its <head> names, in that order, each as the agent
// serves it (src/ui.rs: /app.js is the parts of ui/app/ joined in their names' order), on the
// small fake page of tests/fake-page.cjs. load() runs the deferred scripts in order once the
// page is parsed, then fires DOMContentLoaded, as the browser does. A click as a browser makes
// it: a click on a submit button submits its form, and a form nothing stops leaves the page (a
// <form method="dialog"> closes its dialog instead), which `navigations` records.
//
// The agent is `answer(key, value)`: each request the page sends is in `requests`, with what
// its answer's body weighs (`bytes`, 0 for a 304), its status and the real performance.now()
// when the body arrived (`answeredAt`), even on the virtual clock. serveFrom() sends the others
// to a real agent instead, and idle() waits for its answers. Its timers run on the real
// clock, and its intervals are only recorded in `intervals`, unless the test calls
// useVirtualClock() before load(): then they all run on a clock that advance() moves.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const page = require("./fake-page.cjs");

const { Element, Node, Text, document, body, $ } = page;
const root = path.join(__dirname, "..");
const read = (file) => fs.readFileSync(path.join(root, file), "utf8");
const version = /^version\s*=\s*"([^"]+)"/m.exec(read("Cargo.toml"))[1];
const index = read("ui/index.html").replaceAll("{{version}}", version).replaceAll("{{profile}}", "boss");

// ---------- the scripts, as the agent serves them ----------
const served = read("src/ui.rs");
const consts = new Map();
for (const [, name, file] of served.matchAll(/const (\w+): &str = include_str!\("\.\.\/ui\/([^"]+)"\);/g)) consts.set(name, read(`ui/${file}`));
const appParts = /const APP_JS: &str = concat!\(([^;]*)\);/.exec(served)[1];
consts.set("APP_JS", [...appParts.matchAll(/include_str!\("\.\.\/ui\/([^"]+)"\)/g)].map(([, file]) => read(`ui/${file}`)).join(""));
const routes = new Map();
for (const [, route, name] of served.matchAll(/\.route\(\s*"(\/[\w.-]+\.js)",\s*get\(\|\| async \{ (?:built_in|asset)\("text\/javascript; charset=utf-8", (\w+)\) \}\),?\s*\)/g)) {
  routes.set(route, name);
}
const head = /<head>([\s\S]*?)<\/head>/.exec(index)[1];
const scripts = [...head.matchAll(/<script ([^>]*)><\/script>/g)].map(([, attrs]) => {
  const src = /src="([^"?]+)/.exec(attrs)[1];
  // Deferred, they all run in order once the page is parsed, before DOMContentLoaded.
  assert.match(attrs, /\bdefer\b/, `${src} is deferred`);
  const name = routes.get(src);
  assert.ok(name && consts.has(name), `the agent serves ${src}`);
  return { src, source: consts.get(name) };
});
assert.ok(scripts.length > 40, "the page loads its scripts");

// ---------- the page ----------
/// Mounts the element `tag` of index.html, which has no attributes there, where `into` is.
function mountBare(tag) {
  const marked = index.replace(`<${tag}>`, `<${tag} data-mounted>`);
  page.mount(marked, tag, "data-mounted");
  const node = body.lastChild;
  node.remove();
  node.removeAttribute("data-mounted");
  return node;
}
const headNode = document.createElement("head");
// Its metas (the version and profile the page reads) and its scripts.
for (const [, tag, attrs] of /<head>([\s\S]*?)<\/head>/.exec(index)[1].matchAll(/<(meta|link|script) ([^>]*)>/g)) {
  const node = document.createElement(tag);
  for (const [, key, value] of attrs.matchAll(/([a-zA-Z0-9_:-]+)(?:="([^"]*)")?/g)) node.setAttribute(key, value ?? "");
  headNode.append(node);
}
const bodyNode = mountBare("body");
body.append(...bodyNode.childNodes.slice());
for (const [k, v] of bodyNode.attrs) body.setAttribute(k, v);
document.documentElement.prepend(headNode);
document.head = headNode;
document.documentElement.setAttribute("lang", "en");

// ---------- an element by its id, found as a browser finds it ----------
// A browser finds an element by its id at once; the fake page walks the whole page for it, some
// 5,000 elements, each time. A draw that a test times (tests/task-rows.test.cjs) would measure
// those walks, not the page's work. The element an id found is kept, and used again while it
// still has that id and is on the page; else the page is walked as before.
const walkForId = document.getElementById.bind(document);
const byId = new Map();
document.getElementById = (id) => {
  const kept = byId.get(id);
  if (kept && kept.getAttribute("id") === id && kept.isConnected) return kept;
  const found = walkForId(id);
  if (found) byId.set(id, found);
  else byId.delete(id);
  return found;
};
const walkForSelector = document.querySelector;
document.querySelector = (selector) => (/^#[\w-]+$/.test(selector)
  ? document.getElementById(selector.slice(1))
  : walkForSelector(selector));

// The parts of the browser's DOM the page uses that the fake page doesn't have.
class Event {
  constructor(type, init = {}) {
    Object.assign(this, init);
    this.type = type;
    this.defaultPrevented = false;
  }
  preventDefault() {
    if (this.cancelable !== false) this.defaultPrevented = true;
  }
  stopPropagation() {
    this.stopped = true;
  }
  stopImmediatePropagation() {
    this.stopped = true;
  }
}
class CustomEvent extends Event {}
class KeyboardEvent extends Event {}
class MouseEvent extends Event {}
class InputEvent extends Event {}
class FocusEvent extends Event {}
class SubmitEvent extends Event {}

const listenerHost = {
  addEventListener(type, fn, options) {
    (this.listeners[type] ??= []).push({ fn, once: options?.once });
  },
  removeEventListener(type, fn) {
    this.listeners[type] = (this.listeners[type] ?? []).filter((l) => l.fn !== fn);
  },
  /// Calls the listeners of `event` here; an error in one is the page's, and fails the test.
  dispatchEvent(event) {
    event.target ??= this;
    event.currentTarget = this;
    for (const { fn, once } of [...(this.listeners[event.type] ?? [])]) {
      if (once) this.removeEventListener(event.type, fn);
      const result = fn.call(this, event);
      if (result && typeof result.then === "function") (event.pending ??= []).push(result);
    }
    return !event.defaultPrevented;
  },
};
Object.assign(document, listenerHost, {
  listeners: {},
  readyState: "loading",
  visibilityState: "visible",
  hidden: false,
  title: "Proofkin",
  hasFocus: () => true,
  getSelection: () => ({ toString: () => "", removeAllRanges() {}, rangeCount: 0 }),
});

/// The default actions of a click, as the browser's: none on a disabled control; a checkbox or
/// radio is chosen; a submit button submits its form; a link to #… changes the address.
const navigations = [];
Element.prototype.click = function click() {
  if (["button", "input", "select", "textarea"].includes(this.localName) && this.closest("[disabled]") === this) return true;
  const type = (this.getAttribute("type") ?? "").toLowerCase();
  const toggles = this.localName === "input" && (type === "checkbox" || type === "radio");
  const was = this.checked;
  if (toggles) {
    if (type === "radio") {
      for (const other of document.querySelectorAll(`input[name="${this.getAttribute("name")}"]`)) other.checked = false;
      this.checked = true;
    } else {
      this.checked = !was;
    }
  }
  const event = new MouseEvent("click", { bubbles: true, cancelable: true, button: 0 });
  this.dispatchEvent(event);
  if (event.defaultPrevented) {
    if (toggles) this.checked = was;
    return false;
  }
  if (toggles) {
    if (this.checked !== was) {
      this.dispatchEvent(new InputEvent("input", { bubbles: true }));
      this.dispatchEvent(new Event("change", { bubbles: true }));
    }
    return true;
  }
  // A details' summary opens or closes it, then says so with a toggle event.
  if (this.localName === "summary" && this.parentNode?.localName === "details") {
    const details = this.parentNode;
    details.open = !details.open;
    details.dispatchEvent(new Event("toggle"));
    return true;
  }
  const form = this.closest("form");
  const submits = (this.localName === "button" && (type === "" || type === "submit")) || (this.localName === "input" && type === "submit");
  if (submits && form) {
    form.requestSubmit(this);
    return true;
  }
  const link = this.closest("a[href]");
  if (link) {
    const href = link.getAttribute("href");
    if (href.startsWith("#")) navigate(href);
    else navigations.push(href);
  }
  return true;
};
Element.prototype.requestSubmit = function requestSubmit(submitter = null) {
  const event = new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter });
  this.dispatchEvent(event);
  if (event.defaultPrevented) return;
  // Nothing stopped it: a dialog's form closes its dialog with the button's value, and any
  // other form leaves the page, which a test fails on.
  if ((this.getAttribute("method") ?? "").toLowerCase() === "dialog") {
    const dialog = this.closest("dialog");
    if (dialog) {
      dialog.returnValue = submitter?.getAttribute("value") ?? "";
      dialog.close();
    }
    return;
  }
  navigations.push(`${this.getAttribute("method") ?? "get"} ${this.getAttribute("action") ?? location.pathname} from #${this.id}`);
};
Element.prototype.close = function close(value) {
  if (!this.hasAttribute("open")) return;
  if (value !== undefined) this.returnValue = value;
  this.removeAttribute("open");
  this.dispatchEvent(new Event("close"));
};
Element.prototype.reset = function reset() {
  for (const field of this.querySelectorAll("input, textarea, select")) {
    delete field._value;
    delete field._checked;
    for (const o of field.querySelectorAll("option")) delete o._selected;
  }
};
Element.prototype.blur = function blur() {
  if (document.activeElement === this) document.activeElement = body;
};
Element.prototype.scrollIntoView = function scrollIntoView() {};
Element.prototype.scrollTo = function scrollTo() {};
Element.prototype.setSelectionRange = function setSelectionRange(start, end) {
  this.selectionStart = start;
  this.selectionEnd = end;
};
Element.prototype.select = function select() {};
Element.prototype.checkValidity = function checkValidity() {
  return true;
};
Element.prototype.reportValidity = function reportValidity() {
  return true;
};
Element.prototype.setCustomValidity = function setCustomValidity() {};
Element.prototype.getClientRects = function getClientRects() {
  return [];
};
Element.prototype.animate = function animate() {
  return { finished: Promise.resolve(), cancel() {} };
};
Element.prototype.insertBefore = function insertBefore(node, ref) {
  if (!ref) return this.append(node);
  node.remove();
  node.parentNode = this;
  this.childNodes.splice(this.childNodes.indexOf(ref), 0, node);
  return node;
};
Element.prototype.appendChild = function appendChild(node) {
  this.append(node);
  return node;
};
Element.prototype.removeChild = function removeChild(node) {
  node.remove();
  return node;
};
for (const [name, at] of [["before", 0], ["after", 1]]) {
  Node.prototype[name] = function place(...items) {
    const parent = this.parentNode;
    if (!parent) return;
    const nodes = items.map((i) => (typeof i === "string" ? new Text(i) : i));
    for (const n of nodes) n.remove();
    parent.childNodes.splice(parent.childNodes.indexOf(this) + at, 0, ...nodes);
    for (const n of nodes) n.parentNode = parent;
  };
}
Element.prototype.toggleAttribute = function toggleAttribute(k, force) {
  const on = force ?? !this.hasAttribute(k);
  if (on) this.setAttribute(k, "");
  else this.removeAttribute(k);
  return on;
};
Object.defineProperty(Element.prototype, "classList", {
  get() {
    const node = this;
    const list = () => node.className.split(/\s+/).filter(Boolean);
    const set = (classes) => { node.className = [...new Set(classes)].join(" "); };
    return {
      contains: (k) => list().includes(k),
      add: (...ks) => set([...list(), ...ks]),
      remove: (...ks) => set(list().filter((k) => !ks.includes(k))),
      toggle(k, on) {
        const want = on ?? !list().includes(k);
        if (want) this.add(k);
        else this.remove(k);
        return want;
      },
      replace(a, b) {
        set(list().map((k) => (k === a ? b : k)));
      },
      get length() {
        return list().length;
      },
      [Symbol.iterator]: () => list()[Symbol.iterator](),
    };
  },
});
const property = (name, get, set) => Object.defineProperty(Element.prototype, name, { get, set, configurable: true });
property("tagName", function () { return this.localName.toUpperCase(); });
property("nodeName", function () { return this.localName.toUpperCase(); });
property("ownerDocument", () => document);
property("type", function () {
  const type = this.getAttribute("type");
  if (type) return type.toLowerCase();
  if (this.localName === "button") return "submit";
  if (this.localName === "select") return this.hasAttribute("multiple") ? "select-multiple" : "select-one";
  return this.localName === "input" ? "text" : undefined;
}, function (v) { this.setAttribute("type", v); });
property("name", function () { return this.getAttribute("name") ?? ""; }, function (v) { this.setAttribute("name", v); });
property("title", function () { return this.getAttribute("title") ?? ""; }, function (v) { this.setAttribute("title", v); });
property("href", function () { return this.getAttribute("href") ?? ""; }, function (v) { this.setAttribute("href", v); });
property("placeholder", function () { return this.getAttribute("placeholder") ?? ""; }, function (v) { this.setAttribute("placeholder", v); });
property("content", function () { return this.getAttribute("content") ?? ""; }, function (v) { this.setAttribute("content", v); });
property("readOnly", function () { return this.hasAttribute("readonly"); }, function (v) { this.toggleAttribute("readonly", Boolean(v)); });
property("required", function () { return this.hasAttribute("required"); }, function (v) { this.toggleAttribute("required", Boolean(v)); });
property("multiple", function () { return this.hasAttribute("multiple"); }, function (v) { this.toggleAttribute("multiple", Boolean(v)); });
property("indeterminate", function () { return Boolean(this._indeterminate); }, function (v) { this._indeterminate = Boolean(v); });
property("tabIndex", function () { return Number(this.getAttribute("tabindex") ?? -1); }, function (v) { this.setAttribute("tabindex", v); });
property("form", function () { return this.closest("form"); });
property("elements", function () { return this.querySelectorAll("input, select, textarea, button, fieldset, output"); });
property("options", function () { return this.querySelectorAll("option"); });
property("selectedOptions", function () { return this.querySelectorAll("option").filter((o) => o.selected); });
property("selectedIndex", function () {
  const options = this.querySelectorAll("option");
  const i = options.findIndex((o) => o.selected);
  return i < 0 && options.length && !this.hasAttribute("multiple") ? 0 : i;
}, function (i) {
  this.querySelectorAll("option").forEach((o, at) => { o.selected = at === i; });
});
property("labels", function () { return this.id ? document.querySelectorAll(`label[for="${this.id}"]`) : []; });
property("firstChild", function () { return this.childNodes[0] ?? null; });
property("lastElementChild", function () { return this.children.at(-1) ?? null; });
property("childElementCount", function () { return this.children.length; });
property("nextSibling", function () {
  const siblings = this.parentNode?.childNodes ?? [];
  return siblings[siblings.indexOf(this) + 1] ?? null;
});
property("previousSibling", function () {
  const siblings = this.parentNode?.childNodes ?? [];
  return siblings[siblings.indexOf(this) - 1] ?? null;
});
property("offsetParent", function () { return this.hidden ? null : body; });
for (const k of ["offsetWidth", "offsetHeight", "offsetTop", "offsetLeft", "clientWidth", "clientHeight", "scrollWidth", "scrollHeight", "scrollTop", "scrollLeft"]) {
  property(k, function () { return this[`_${k}`] ?? 0; }, function (v) { this[`_${k}`] = v; });
}
property("innerText", function () { return this.textContent; }, function (v) { this.textContent = v; });
property("validity", () => ({ valid: true }));
property("validationMessage", () => "");
property("isContentEditable", () => false);
property("returnValue", function () { return this._returnValue ?? ""; }, function (v) { this._returnValue = String(v); });
property("files", function () { return this._files ?? []; }, function (v) { this._files = v; });
property("valueAsNumber", function () { return this.value === "" ? NaN : Number(this.value); }, function (v) { this.value = String(v); });
Object.defineProperty(Text.prototype, "nodeValue", { get() { return this.data; }, set(v) { this.data = String(v); } });

// ---------- the browser around the page ----------
/// A store as localStorage and sessionStorage are.
class Storage {
  #items = new Map();
  getItem(k) {
    return this.#items.has(k) ? this.#items.get(k) : null;
  }
  setItem(k, v) {
    this.#items.set(k, String(v));
  }
  removeItem(k) {
    this.#items.delete(k);
  }
  clear() {
    this.#items.clear();
  }
  key(i) {
    return [...this.#items.keys()][i] ?? null;
  }
  get length() {
    return this.#items.size;
  }
}
const sessionStorage = new Storage();
// Signed in, as the agent's link signs a tab in (ui/link.js).
sessionStorage.setItem("proofkin-ui-session", "t0ken");

const location = {
  protocol: "http:", hostname: "127.0.0.1", host: "127.0.0.1:7420", port: "7420", origin: "http://127.0.0.1:7420",
  pathname: "/", search: "", hash: "",
  get href() {
    return `${this.origin}${this.pathname}${this.search}${this.hash}`;
  },
  reload: () => assert.fail("the page reloaded itself"),
  assign: (url) => navigations.push(url),
  replace: (url) => navigations.push(url),
};
const history = {
  state: null,
  replaceState(state, _, url) {
    this.state = state;
    if (url !== undefined) setAddress(url);
  },
  pushState(state, _, url) {
    this.state = state;
    if (url !== undefined) setAddress(url);
  },
  back() {},
};
function setAddress(url) {
  const u = new URL(String(url), location.href);
  Object.assign(location, { pathname: u.pathname, search: u.search, hash: u.hash });
}
/// The address changes to `hash`, as a click on a link to it does.
function navigate(hash) {
  if (location.hash === hash) return;
  location.hash = hash;
  win.dispatchEvent(new Event("hashchange"));
}

// The agent: each request the page sends, with an answer as the agent's for those the test
// needs; any other read answers that the agent has nothing there.
const requests = [];
const answers = new Map();
const answer = (key, value) => answers.set(key, value);
function response(status, value, etag = null) {
  const text = status === 304 ? "" : JSON.stringify(value);
  return {
    ok: status >= 200 && status < 300, status, statusText: status === 200 ? "OK" : status === 304 ? "Not Modified" : "Not Found",
    headers: {
      get: (k) => (k.toLowerCase() === "content-type" ? "application/json" : k.toLowerCase() === "etag" ? etag : null),
    },
    json: async () => JSON.parse(text),
    text: async () => text,
    body: null,
    bytes: Buffer.byteLength(text),
  };
}
async function fetch(url, options = {}) {
  const sent = { method: (options.method ?? "GET").toUpperCase(), path: String(url), status: null, bytes: 0 };
  const res = await answerOf(url, options, sent);
  Object.assign(sent, { status: res.status, bytes: res.bytes, answeredAt: performance.now() });
  return res;
}
async function answerOf(url, options, record) {
  const method = record.method;
  const p = record.path;
  const sent = options.body === undefined ? undefined : JSON.parse(options.body);
  requests.push(Object.assign(record, { body: sent, headers: options.headers ?? {} }));
  if (options.signal?.aborted) throw Object.assign(new Error("aborted"), { name: "AbortError" });
  const key = `${method} ${p.split("?")[0]}`;
  const value = answers.get(`${method} ${p}`) ?? answers.get(key);
  if (value === undefined && agent) return forward(p, options, method);
  if (value === undefined) {
    if (method !== "GET") return response(500, { error: `the test's agent has no answer for ${key}` });
    return response(404, { error: `nothing at ${key}` });
  }
  let answered = typeof value === "function" ? value(sent, { path: p, headers: options.headers ?? {} }) : value;
  // An answer can wait, as a slow agent's does, until the test says what it is.
  if (typeof answered?.then === "function") answered = await answered;
  if (answered instanceof Versioned) return response(answered.status, answered.body, answered.etag);
  return response(answered?.status ?? 200, answered?.status ? answered.body : answered);
}

// ---------- a real agent ----------
/// The real agent serveFrom() names: its address and its token.
let agent = null;
/// How many of the page's requests the real agent hasn't answered yet.
let forwarding = 0;
/// Sends each request answer() has no answer for to the real agent at `base` (its address, as
/// http://127.0.0.1:PORT), signed in with `token` (#3182). Its answers' `bytes` are what their
/// bodies weigh as read, uncompressed.
function serveFrom(base, token) {
  agent = { base, token };
}
async function forward(p, options, method) {
  const headers = new Headers(options.headers ?? {});
  headers.set("Authorization", `Bearer ${agent.token}`);
  forwarding += 1;
  try {
    const res = await globalThis.fetch(new URL(p, agent.base), { method, headers, body: options.body, signal: options.signal });
    const text = await res.text();
    return {
      ok: res.ok, status: res.status, statusText: res.statusText, headers: res.headers,
      json: async () => JSON.parse(text),
      text: async () => text,
      body: null,
      bytes: Buffer.byteLength(text),
    };
  } finally {
    forwarding -= 1;
  }
}
/// Waits until the page has sent nothing to the real agent for a few rounds of its timers, and
/// each request it sent is answered: fails after `limitMs`.
async function idle(limitMs = 120000) {
  const until = Date.now() + limitMs;
  for (let quiet = 0; quiet < 5;) {
    await settle();
    await new Promise((resolve) => setTimeout(resolve, 20));
    quiet = forwarding ? 0 : quiet + 1;
    if (Date.now() > until) throw new Error(`the page's requests didn't end in ${limitMs} ms`);
  }
}
/// An answer of a collection the agent versions (#3181): its status (304 for nothing changed),
/// its body and its ETag.
class Versioned {
  constructor(status, body, etag) {
    Object.assign(this, { status, body, etag });
  }
}
/// The page's stream of the agent's events (/api/events). `EventSource.last` is the one opened
/// last, and `EventSource.bytes` what the events sent on every stream weigh.
class EventSource {
  static CLOSED = 2;
  static bytes = 0;
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.listeners = {};
    EventSource.last = this;
  }
  addEventListener(type, fn) {
    (this.listeners[type] ??= []).push(fn);
  }
  removeEventListener() {}
  close() {
    this.readyState = 2;
  }
  /// The stream opens, as the agent answers it.
  open() {
    this.readyState = 1;
    this.onopen?.({ type: "open" });
  }
  /// The agent sends `data` (an object, sent as JSON) as an event of `type` ("message" for one
  /// with no type, which onmessage gets).
  send(data, type = "message") {
    assert.equal(this.readyState, 1, "the agent sends on an open stream");
    const text = JSON.stringify(data ?? "");
    EventSource.bytes += Buffer.byteLength(`event: ${type}${String.fromCharCode(10)}data: ${text}`);
    const event = { type, data: text };
    if (type === "message") this.onmessage?.(event);
    for (const fn of this.listeners[type] ?? []) fn(event);
  }
}
class Observer {
  observe() {}
  unobserve() {}
  disconnect() {}
  takeRecords() {
    return [];
  }
}

const intervals = [];
const unref = (timer) => {
  timer?.unref?.();
  return timer;
};
const toasts = () => document.querySelectorAll("#toasts .toast").map((t) => `${t.className}: ${t.textContent}`);

const win = Object.assign(Object.create(listenerHost), {
  listeners: {},
  document, Node, Text, Element, HTMLElement: Element, HTMLInputElement: Element, HTMLButtonElement: Element,
  HTMLSelectElement: Element, HTMLTextAreaElement: Element, HTMLFormElement: Element, HTMLDialogElement: Element,
  HTMLAnchorElement: Element, SVGElement: Element,
  Event, CustomEvent, KeyboardEvent, MouseEvent, InputEvent, FocusEvent, SubmitEvent,
  location, history, localStorage: new Storage(), sessionStorage, fetch, EventSource,
  ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer,
  navigator: { clipboard: { writeText: async () => {} }, userAgent: "node", language: "en", languages: ["en"], platform: "Win32", onLine: true },
  matchMedia: (query) => ({ media: query, matches: false, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }),
  getComputedStyle: () => new Proxy({ getPropertyValue: () => "" }, { get: (t, k) => (k in t ? t[k] : "") }),
  getSelection: () => document.getSelection(),
  CSS: { escape: (s) => String(s).replace(/["\\]/g, "\\$&"), supports: () => true },
  console, URL, URLSearchParams, AbortController, AbortSignal, TextEncoder, TextDecoder, Blob: globalThis.Blob,
  FormData: class FormData {}, Headers: globalThis.Headers, crypto: globalThis.crypto, structuredClone,
  XMLSerializer: class XMLSerializer {
    serializeToString() {
      return "<svg/>";
    }
  },
  queueMicrotask,
  setTimeout: (fn, ms, ...args) => (clock ? later(fn, ms, args, null) : unref(setTimeout(fn, ms, ...args))),
  clearTimeout: (id) => (clock ? clock.timers.delete(id) : clearTimeout(id)),
  setInterval: (fn, ms) => {
    intervals.push({ fn, ms });
    return clock ? later(fn, ms, [], Math.max(1, Number(ms) || 0)) : intervals.length;
  },
  clearInterval: (id) => clock?.timers.delete(id),
  requestAnimationFrame: (fn) => unref(setTimeout(() => fn(Date.now()), 0)),
  cancelAnimationFrame: clearTimeout,
  requestIdleCallback: (fn) => unref(setTimeout(() => fn({ timeRemaining: () => 50, didTimeout: false }), 0)),
  cancelIdleCallback: clearTimeout,
  open: () => null,
  scrollTo() {},
  scrollBy() {},
  focus() {},
  print() {},
  alert: () => assert.fail("the page called alert()"),
  confirm: () => assert.fail("the page called confirm()"),
  innerWidth: 1280, innerHeight: 900, devicePixelRatio: 1, scrollX: 0, scrollY: 0,
  isSecureContext: true, origin: location.origin,
});
win.window = win;
win.self = win;
win.globalThis = win;
win.top = win;
win.parent = win;
document.defaultView = win;
const context = vm.createContext(win);

// Errors the page doesn't catch fail the test, with where they came from.
const pageErrors = [];
process.on("unhandledRejection", (err) => pageErrors.push(err));

const settle = async (rounds = 20) => {
  for (let i = 0; i < rounds; i += 1) {
    await new Promise((resolve) => setImmediate(resolve));
    if (clock) runDue(clock.now);
  }
  // The frame that draws what the page's live updates asked to draw (#3184), then what those
  // draws started, such as a card's read of a setting.
  if (win.flushRedraws?.()?.length) await settle(rounds);
};

// ---------- the clock ----------
/// The virtual clock, once useVirtualClock() set it: its time `now` (ms), and the page's timers
/// by ID, each with when it is due (`at`) and, an interval's, how often it repeats (`every`).
let clock = null;
/// Runs the page's timers, its intervals and Date on a virtual clock from `start` (ms): a timer
/// runs only once advance() moves the clock past it, or settle() finds it due. Call it before
/// load().
function useVirtualClock(start) {
  clock = { now: start, next: 1, timers: new Map() };
  const Real = Date;
  win.Date = class extends Real {
    constructor(...args) {
      super(...(args.length ? args : [clock.now]));
    }
    static now() {
      return clock.now;
    }
  };
  return { now: () => clock.now, advance };
}
function later(fn, ms, args, every) {
  const id = clock.next++;
  clock.timers.set(id, { at: clock.now + Math.max(0, Number(ms) || 0), fn, args, every });
  return id;
}
/// Runs each timer due by `time`, in the order they are due, once each.
function runDue(time) {
  const due = [...clock.timers].filter(([, t]) => t.at <= time).sort(([a, x], [b, y]) => x.at - y.at || a - b);
  for (const [id] of due) {
    const timer = clock.timers.get(id);
    if (!timer) continue;
    if (timer.every) timer.at += timer.every;
    else clock.timers.delete(id);
    try {
      timer.fn(...timer.args);
    } catch (err) {
      pageErrors.push(err);
    }
  }
}
/// Moves the virtual clock on by `ms`, running each timer as it falls due, and letting what it
/// started settle before the next.
async function advance(ms) {
  const until = clock.now + ms;
  await settle();
  for (;;) {
    const next = Math.min(...[...clock.timers.values()].map((t) => t.at));
    if (!(next <= until)) break;
    clock.now = Math.max(clock.now, next);
    runDue(clock.now);
    await settle();
  }
  clock.now = until;
  await settle();
}

// ---------- loading the page as the browser does ----------
async function load() {
  document.readyState = "interactive";
  for (const { src, source } of scripts) {
    try {
      new vm.Script(source, { filename: src }).runInContext(context);
    } catch (err) {
      throw new Error(`${src} failed as it ran: ${err.stack ?? err}`);
    }
    await settle(1);
  }
  const ready = new Event("DOMContentLoaded", { bubbles: true });
  document.dispatchEvent(ready);
  await Promise.all(ready.pending ?? []);
  document.readyState = "complete";
  win.dispatchEvent(new Event("load"));
  await settle();
}


module.exports = {
  $, Element, Event, EventSource, InputEvent, Node, Text, Versioned, answer, body, consts, context, document, idle, index,
  intervals, load, location, navigate, navigations, pageErrors, requests, scripts, serveFrom, settle, toasts,
  useVirtualClock, version, win,
};