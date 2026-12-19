// The Inbox's setup controls on the whole page (#2563), run by tests/ui.rs. Unlike the other
// Inbox tests, which load inbox.js alone and call initInbox() themselves, this one loads
// ui/index.html with every script its <head> names, in that order, each as the agent serves
// it (src/ui.rs: /app.js is the parts of ui/app/ joined in their names' order), on the small
// fake page of tests/fake-page.cjs. The browser runs deferred scripts in order once the page
// is parsed, then fires DOMContentLoaded: the test does the same, and then drives the Inbox's
// Ignored fold, Settings › Inbox (its handlers and Assigned work) and the GitHub tracker's Inbox
// settings with clicks as a browser makes them, where a
// click on a submit button submits its form and a form nothing stops leaves the page (a
// <form method="dialog"> closes its dialog instead). Each save must send its one request to
// the agent, and Cancel none.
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
const at = (src) => scripts.findIndex((s) => s.src === src);
// What broke the Inbox (#2563): scripts after app.js, which wires the page up.
assert.ok(at("/app.js") < at("/inbox.js") && at("/app.js") < at("/settings.js"));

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
function response(status, value) {
  const text = JSON.stringify(value);
  return {
    ok: status >= 200 && status < 300, status, statusText: status === 200 ? "OK" : "Not Found",
    headers: { get: (k) => (k.toLowerCase() === "content-type" ? "application/json" : null) },
    json: async () => JSON.parse(text),
    text: async () => text,
    body: null,
  };
}
async function fetch(url, options = {}) {
  const method = (options.method ?? "GET").toUpperCase();
  const p = String(url);
  const sent = options.body === undefined ? undefined : JSON.parse(options.body);
  requests.push({ method, path: p, body: sent });
  if (options.signal?.aborted) throw Object.assign(new Error("aborted"), { name: "AbortError" });
  const key = `${method} ${p.split("?")[0]}`;
  const value = answers.get(`${method} ${p}`) ?? answers.get(key);
  if (value === undefined) {
    if (method !== "GET") return response(500, { error: `the test's agent has no answer for ${key}` });
    return response(404, { error: `nothing at ${key}` });
  }
  const answered = typeof value === "function" ? value(sent) : value;
  return response(answered?.status ?? 200, answered?.status ? answered.body : answered);
}
/// The requests that change something (not GETs) sent while `work` ran. The handler dialog's
/// questions for its Rule of Two's legs (#2668) change nothing, and are left out.
async function writes(work) {
  const before = requests.length;
  await work();
  await settle();
  return requests.slice(before).filter((r) => r.method !== "GET" && r.path !== "/api/inbox/actions/rule-of-two");
}

class EventSource {
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.listeners = {};
  }
  addEventListener(type, fn) {
    (this.listeners[type] ??= []).push(fn);
  }
  removeEventListener() {}
  close() {
    this.readyState = 2;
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
  setTimeout: (fn, ms, ...args) => unref(setTimeout(fn, ms, ...args)),
  clearTimeout,
  setInterval: (fn, ms) => {
    intervals.push({ fn, ms });
    return intervals.length;
  },
  clearInterval() {},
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
  for (let i = 0; i < rounds; i += 1) await new Promise((resolve) => setImmediate(resolve));
};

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

// ---------- what the agent has ----------
const APP = "github.com/acme/app";
const review = {
  kind: "review", about: "Someone asks you to review a pull request", on: true, actions: { review: { policy: "practice" } }, auto: "away",
  budget: { model_calls_per_day: 50, workiq_calls_per_day: 50, looks_per_day: 300 }, about_shown: "Someone asks you to review a pull request",
};
let handlerList = [review];
const handlersAnswer = () => ({
  handlers: handlerList,
  actions: [
    { action: "reply", about: "reply in the Teams thread it was asked in", policy: "practice" },
    { action: "review", about: "comment on or review a pull request, in its threads", policy: "practice" },
  ],
  policies: ["off", "practice", "ask", "auto"],
  places: [{ place: "one-on-one", about: "your 1:1 chats in Teams" }, { place: "github", about: "GitHub's notifications" }],
  builtins: [{
    name: "assigned-work", kind: "work-item", about: "An issue or a work item assigned to you",
    follow: { until: "pull-request-merged", every_mins: 30, for_hours: 168, max_runs: 10 },
  }],
  auto_approvals_forbidden_by: null,
});
const me = {
  name: "boss", short: "abc123", id: "abc123def456", ticket: "ticket0123456789abcdefghij", profile: "boss", version,
  network: "internet", relay: "relay.example", service: true, paused: false, standby: false,
  providers: ["copilot"], accounts: [{ provider: "copilot", account: "ada" }], models: {},
  access: "workspace-write", workspace: "C:/work", serving: true, can_invite: false,
  ui_hosts: [], ui_hosts_link_only: [], shares: [],
};
answer("GET /api/state", () => ({
  me, peers: [], trusted: [], squads: [], feed: [], tasks: [], ignored: [], projects: [], peer_names: {}, approvals: [], builtin_checks: [], seq: 1,
}));
answer("GET /api/inbox/actions", handlersAnswer);
answer("POST /api/inbox/actions", (sent) => {
  const handler = { ...review, ...sent, about_shown: sent.about };
  handlerList = [...handlerList, handler];
  return { handler, notice: null, handlers: handlersAnswer() };
});
answer("PUT /api/inbox/actions/review", (sent) => {
  const handler = { ...review, ...sent, about_shown: sent.about };
  handlerList = handlerList.map((h) => (h.kind === "review" ? handler : h));
  return { handler, notice: null, handlers: handlersAnswer() };
});
const inboxRepo = {
  name: APP, host: "github.com", slug: "acme/app", connected: true, on: false, description: "", channels: [], review_in: [],
};
answer("GET /api/inbox/repos", () => ({ repos: [inboxRepo] }));
answer("PUT /api/inbox/repos", (sent) => {
  Object.assign(inboxRepo, sent);
  return { repos: [inboxRepo] };
});
answer("GET /api/github", {
  account: { user: "ada", host: "github.com" }, serving: true,
  accounts: [{ login: "ada", host: "github.com", active: true, scopes: ["repo"] }],
  repos: [{ name: APP, slug: "acme/app", host: "github.com", branch: "main", branches: [] }],
});
answer("GET /api/standin", {
  offer: {
    knowledge: [], mcp: [],
    skills: [{ name: "release-notes", description: "Writes a release's notes" }, { name: "bug-triage", description: "Sorts new bugs" }],
  },
  topics: [],
});
// The Inbox's requests: ignored ones, folded apart.
const ignoredRequest = (id, asked) => ({
  id, state: "ignored", revision: 1, asked_ms: asked, headline: "Weekly digest", from: "News", item_count: 1,
  places: [{ source: "mail", source_name: "mail", where: "Inbox", link: null, at_ms: asked }], link: null, refs: [], account: null,
  triage: {
    verdict: "none", kind: null, repo: null, missing: [], confidence: 80, summary: "", why: "A newsletter.", at_ms: asked, model: null,
    by: "rules", current: true,
  },
  graded: null, grades: [],
});
let ignoredRequests = [ignoredRequest("e5f6a7b8", 9500)];
answer("GET /api/inbox", () => ({ on: true, requests: ignoredRequests, counts: { ignored: ignoredRequests.length }, tallies: {} }));
answer("GET /api/inbox/runs", { runs: [] });
answer("GET /api/inbox/follows", { follows: [] });
let assigned = { settings: { work_repositories_only: false, me: {}, members: {} }, error: null, follows: [] };
answer("GET /api/inbox/assigned-work", () => assigned);
answer("PUT /api/inbox/assigned-work", (sent) => {
  assigned = { ...assigned, settings: sent };
  return assigned;
});
// What the page reads first, as it starts (startSession).
answer("GET /api/playbooks", { playbooks: [] });
answer("GET /api/skills", { skills: [], agents: [] });
answer("GET /api/workiq", { own: true, signed_in: false, profile: "boss", hint: "proofkin auth login workiq --profile boss" });
answer("GET /api/tracker", { linked: false, signed_in: true, other: [] });

// ---------- the cases ----------
const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
async function click(node) {
  assert.ok(node, "the control is on the page");
  node.click();
  await settle();
}
async function type(input, text) {
  input.value = text;
  input.dispatchEvent(new InputEvent("input", { bubbles: true }));
  await settle();
}
/// Picks `value` in `select`, as the browser does once the owner picks its option.
async function choose(select, value) {
  assert.ok(select.querySelectorAll("option").some((o) => o.value === value), `${select.id} offers ${value}`);
  select.value = value;
  select.dispatchEvent(new InputEvent("input", { bubbles: true }));
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
}
/// Opens Settings › `section` with clicks, as the owner does.
async function openSettings(section) {
  await click($("#settings-open"));
  await click($(`#settings-nav a[data-section="${section}"]`));
  assert.equal($(`#settings-${section}`).hidden, false, `Settings › ${section} shows`);
}

(async () => {
  // As parsed, before any script: the Inbox's dialogs can't be saved, and the repository's
  // form doesn't close its dialog on its own, so nothing is lost until inbox.js wires them.
  assert.equal($("#inbox-handler-save").disabled, true, "the handler dialog's Save waits for inbox.js");
  assert.equal($("#inbox-repo-save").disabled, true, "the repository dialog's Save waits for inbox.js");
  assert.equal($("#inbox-assigned-save").disabled, true, "the assigned-work dialog's Save waits for inbox.js");
  assert.notEqual($("#inbox-repo-form").getAttribute("method"), "dialog");
  await load();
  assert.deepEqual(pageErrors, [], "the page loads without an error it doesn't catch");
  // app.js looks for the functions and values of the scripts after it (inbox.js, standin.js,
  // settings.js, start.js…) and uses them only if they are there; once the page has loaded,
  // they all are.
  const app = consts.get("APP_JS");
  const guarded = new Set([...app.matchAll(/typeof (\w+) === "function"/g)].map(([, name]) => name));
  for (const name of ["initInbox", "loadInbox", "loadInboxHandlers", "loadInboxAssigned", "loadStandin", "loadOwnerName", "startRender"]) {
    assert.ok(guarded.has(name), `app.js looks for ${name}`);
  }
  const missing = [...guarded].filter((name) => vm.runInContext(`typeof ${name}`, context) !== "function");
  assert.deepEqual(missing, [], "every function app.js looks for is on the page");
  const values = new Set([...app.matchAll(/typeof (\w+) [!=]== "undefined"/g)].map(([, name]) => name));
  assert.ok(values.has("settingsPage") && values.has("workerState"), "app.js looks for settings.js's and workers.js's state");
  const undefinedValues = [...values].filter((name) => vm.runInContext(`typeof ${name}`, context) === "undefined");
  assert.deepEqual(undefinedValues, [], "every value app.js looks for is on the page");
  // The page's first read ran each one it guards: the Inbox's, the stand-in's and the owner's name.
  const read = new Set(requests.filter((r) => r.method === "GET").map((r) => r.path.split("?")[0]));
  for (const path of ["/api/inbox", "/api/inbox/actions", "/api/inbox/assigned-work", "/api/standin", "/api/profile/name"]) {
    assert.ok(read.has(path), `the page read ${path} as it started`);
  }

  // The Inbox's Ignored fold: opened, it stays open when the Inbox is drawn again, and closed,
  // stays closed. The page reads the Inbox again on its own every 20 s.
  const fold = $("#inbox-ignored");
  const summary = $("#inbox-ignored-summary");
  const inboxTimer = intervals.find((t) => String(t.fn).includes("loadInbox("));
  assert.ok(inboxTimer, "the page reads the Inbox again now and then");
  const again = async (requests) => {
    ignoredRequests = requests;
    inboxTimer.fn();
    await settle();
  };
  assert.equal($("#inbox-panel").hidden, false, "the Inbox shows");
  assert.equal(fold.hidden, false, "its Ignored fold shows");
  assert.equal(fold.open, false, "folded at first");
  await click(summary);
  assert.equal(fold.open, true);
  await again([...ignoredRequests, ignoredRequest("f6a7b8c9", 9600)]);
  // A new request waits for "N new – show" (#2893); shown, the Inbox is drawn again.
  assert.equal(words(summary), "Ignored (1)", "a new request waits to be shown");
  assert.equal(words($("#inbox-fresh-show")), "1 new – show");
  await click($("#inbox-fresh-show"));
  assert.equal(words(summary), "Ignored (2)", "the Inbox was drawn again");
  assert.equal(fold.open, true, "the fold remembers it was open");
  await click(summary);
  assert.equal(fold.open, false);
  await again(ignoredRequests.slice(0, 1));
  assert.equal(words(summary), "Ignored (1)");
  assert.equal(fold.open, false, "the fold remembers it was closed");

  // Settings › Inbox, its handlers loaded.
  await openSettings("inbox");
  const add = $("#inbox-handler-add");
  assert.equal(add.hidden, false, "Add a handler… shows once the handlers are read");

  // Add a handler…: the dialog opens; its built-in picker, Follow, Until and skill search work;
  // and Save sends the handler, once.
  const dialog = $("#inbox-handler-dialog");
  const followFields = $("#inbox-handler-follow-fields");
  const skillRow = (name) => $("#inbox-handler-skills-list").querySelector(`input[value="${name}"]`).closest("label");
  let sent = await writes(async () => {
    await click(add);
    assert.equal(dialog.open, true, "Add a handler… opens its dialog");
    assert.equal($("#inbox-handler-save").disabled, false, "its Save is ready");
    // Start from: a built-in brings its kind and its follow; a kind of your own is typed.
    assert.equal($("#inbox-handler-builtin-field").hidden, false, "it offers the built-in handlers");
    await choose($("#inbox-handler-builtin"), "assigned-work");
    assert.equal($("#inbox-handler-kind").value, "work-item");
    assert.equal($("#inbox-handler-kind").readOnly, true);
    assert.equal($("#inbox-handler-follow").checked, true, "the built-in's follow comes with it");
    assert.equal(followFields.hidden, false);
    assert.equal($("#inbox-handler-until").value, "pull-request-merged");
    await choose($("#inbox-handler-builtin"), "");
    assert.equal($("#inbox-handler-kind").readOnly, false, "a kind of your own is typed");
    await type($("#inbox-handler-kind"), "release-question");
    await type($("#inbox-handler-about"), "Someone asks when a release ships");
    // A kind of your own takes at least one action, ticked before it is sent (#2564).
    await click($("#inbox-handler-action-reply-take"));
    // Follow shows its fields only while ticked; Until's own condition shows its line.
    await click($("#inbox-handler-follow"));
    assert.equal($("#inbox-handler-follow").checked, false);
    assert.equal(followFields.hidden, true, "unticked, Follow hides its fields");
    await click($("#inbox-handler-follow"));
    assert.equal(followFields.hidden, false, "ticked, Follow shows its fields");
    assert.equal($("#inbox-handler-condition-field").hidden, true);
    await choose($("#inbox-handler-until"), "custom");
    assert.equal($("#inbox-handler-condition-field").hidden, false, "a condition of your own asks for it");
    await type($("#inbox-handler-condition"), "Ada says it shipped");
    // The skill search finds a skill the handler doesn't have yet, which is then ticked.
    assert.equal(skillRow("release-notes").hidden, true, "a skill it doesn't have waits for a search");
    await type($("#inbox-handler-skill-search"), "release");
    assert.equal(skillRow("release-notes").hidden, false, "the search finds it");
    assert.equal(skillRow("bug-triage").hidden, true, "and only it");
    assert.equal(words($("#inbox-handler-skill-status")), '1 skill matches "release".');
    await click(skillRow("release-notes").querySelector("input"));
    await click($("#inbox-handler-save"));
  });
  assert.deepEqual(navigations, [], "no form left the page");
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`), ["POST /api/inbox/actions"]);
  assert.equal(sent[0].body.kind, "release-question");
  assert.equal(sent[0].body.about, "Someone asks when a release ships");
  assert.equal("builtin" in sent[0].body, false, "a kind of your own, not the built-in");
  assert.deepEqual(sent[0].body.follow, { until: { custom: "Ada says it shipped" }, every_mins: 30, for_hours: 168, max_runs: 10 });
  assert.deepEqual(sent[0].body.skills, ["release-notes"]);
  assert.deepEqual(sent[0].body.actions, { reply: "practice" });
  assert.equal(dialog.open, false, "the dialog closes once saved");

  // A handler's Change…: Save sends the change.
  sent = await writes(async () => {
    await click($('#inbox-handlers [data-handler="review"] [data-handler-change]'));
    assert.equal(dialog.open, true, "Change… opens the dialog");
    await type($("#inbox-handler-about"), "Someone asks you to review their pull request");
    await click($("#inbox-handler-save"));
  });
  assert.deepEqual(navigations, []);
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`), ["PUT /api/inbox/actions/review"]);
  assert.equal(sent[0].body.about, "Someone asks you to review their pull request");
  assert.equal(dialog.open, false);

  // Cancel closes it and sends nothing.
  sent = await writes(async () => {
    await click(add);
    assert.equal(dialog.open, true);
    await click($("#inbox-handler-cancel"));
  });
  assert.deepEqual(sent, []);
  assert.equal(dialog.open, false, "Cancel closes the dialog");

  // Assigned work › Change…: its dialog opens, Save sends the settings once, Cancel nothing.
  const assignedDialog = $("#inbox-assigned-dialog");
  const change = $("#inbox-assigned-change");
  assert.equal(change.hidden, false, "Assigned work › Change… shows once its settings are read");
  sent = await writes(async () => {
    await click(change);
    assert.equal(assignedDialog.open, true, "Assigned work › Change… opens its dialog");
    assert.equal($("#inbox-assigned-save").disabled, false, "its Save is ready");
    await type($("#inbox-assigned-me"), "github.com: ada");
    await click($("#inbox-assigned-save"));
  });
  assert.deepEqual(navigations, [], "no form left the page");
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`), ["PUT /api/inbox/assigned-work"]);
  assert.deepEqual(sent[0].body.me, { "github.com": ["ada"] });
  assert.equal(assignedDialog.open, false, "the dialog closes once saved");
  sent = await writes(async () => {
    await click(change);
    assert.equal(assignedDialog.open, true);
    await click($("#inbox-assigned-cancel"));
  });
  assert.deepEqual(sent, []);
  assert.equal(assignedDialog.open, false, "Cancel closes the dialog");

  // The repositories' Inbox settings (Settings › GitHub and the tracker): Add a channel adds a
  // row, and Save sends it with the rest, once.
  await openSettings("github");
  const repoDialog = $("#inbox-repo-dialog");
  const settingsButton = () => document.querySelector(`#github [data-inbox-settings="${APP}"]`);
  sent = await writes(async () => {
    await click(settingsButton());
    assert.equal(repoDialog.open, true, "the repository's Inbox settings open");
    assert.equal($("#inbox-repo-save").disabled, false, "its Save is ready");
    await type($("#inbox-repo-description"), "The app's code");
    await click($("#inbox-repo-add-channel"));
    const rows = $("#inbox-repo-channels").querySelectorAll(".inbox-channel");
    assert.equal(rows.length, 1, "Add a channel adds a row");
    const [team, channel] = rows[0].querySelectorAll("input");
    assert.equal(document.activeElement, team, "and goes to its team");
    await type(team, "Platform");
    await type(channel, "General");
    await click($("#inbox-repo-save"));
  });
  assert.deepEqual(navigations, [], "no form left the page");
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`), ["PUT /api/inbox/repos"]);
  assert.equal(sent[0].body.description, "The app's code");
  assert.deepEqual(sent[0].body.channels, [{ team: "Platform", channel: "General" }]);
  assert.equal(repoDialog.open, false, "the dialog closes once saved");
  sent = await writes(async () => {
    await click(settingsButton());
    assert.equal(repoDialog.open, true);
    await click($("#inbox-repo-cancel"));
  });
  assert.deepEqual(sent, []);
  assert.equal(repoDialog.open, false, "Cancel closes the dialog");

  assert.deepEqual(navigations, []);
  assert.deepEqual(pageErrors, []);
  // An error the page shows is a bug, unless it is the test's agent having nothing to answer
  // a read with, which the Inbox doesn't need.
  assert.deepEqual(toasts().filter((t) => t.startsWith("toast error") && !t.includes(": nothing at GET ")), [], "the page shows no error");
  console.log("ok: the Inbox's setup controls work on the whole page, its scripts in order");
})().catch((err) => {
  console.error(err);
  console.error("toasts:", toasts());
  process.exit(1);
});
