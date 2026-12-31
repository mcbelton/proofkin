// Cases for the agent factory's dialog (ui/factory.js): the Deployments form says why it
// can't deploy before it sends, smoke checks can't be released, Evaluate shows the last result, and approving a
// release redraws Deployments; with --list, the card's list of agents; with --catalog, its
// Agents from peers dialog; with --delete, deleting an agent never released, with its Undo, and
// pages that follow a deletion; with --accessibility, its WCAG checks. tests/ui.rs runs this with
// node, on a small fake page: the script runs with app.js's functions (tests/app-loader.cjs).
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement } = require("./app-loader.cjs");

// ---------- a fake page: what factory.js uses of the DOM ----------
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
}

class Text extends Node {
  constructor(data) {
    super();
    this.data = String(data);
  }
  get textContent() {
    return this.data;
  }
  set textContent(v) {
    this.data = String(v);
  }
}

const kebab = (s) => s.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

class Element extends Node {
  constructor(tag) {
    super();
    this.localName = tag.toLowerCase();
    this.attrs = new Map();
    this.childNodes = [];
    this.listeners = {};
    this.style = {};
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
    return { toggle: (k, on) => {
      const classes = new Set(this.className.split(/\s+/).filter(Boolean));
      if (on) classes.add(k);
      else classes.delete(k);
      this.className = [...classes].join(" ");
    } };
  }
  set tabIndex(n) {
    this.setAttribute("tabindex", n);
  }
  get children() {
    return this.childNodes.filter((c) => c instanceof Element);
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
  replaceWith(...items) {
    const parent = this.parentNode;
    if (!parent) return;
    const nodes = items.map((i) => (typeof i === "string" ? new Text(i) : i));
    for (const n of nodes) if (n !== this) n.remove();
    parent.childNodes.splice(parent.childNodes.indexOf(this), 1, ...nodes);
    this.parentNode = null;
    for (const n of nodes) n.parentNode = parent;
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
    return this.querySelectorAll(selector)[0] ?? null;
  }
  addEventListener(type, fn, options) {
    (this.listeners[type] ??= []).push({ fn, once: options?.once, capture: options?.capture });
  }
  removeEventListener(type, fn) {
    this.listeners[type] = (this.listeners[type] ??= []).filter((l) => l.fn !== fn);
  }
  // Run capture first (guardDialog), then bubble up; what the listeners return is kept on the
  // event, so a test can wait for an async handler to end.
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
      if (!["click", "submit", "change", "input", "keydown"].includes(event.type)) break;
    }
    return !event.defaultPrevented;
  }
  click() {
    return this.dispatchEvent(newEvent("click"));
  }
  focus() {
    document.activeElement = this;
  }
  showModal() {
    this.setAttribute("open", "");
  }
  close() {
    this.removeAttribute("open");
    this.dispatchEvent(newEvent("close"));
  }
  reset() {
    for (const n of this.querySelectorAll("input, textarea, select")) {
      delete n._value;
      delete n._checked;
      delete n._selected;
    }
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

// Selectors: lists of compounds (tag, #id, .class, [attr], [attr=v], [attr="v"], :checked,
// :not(...)) joined by descendant combinators.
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
  const c = { tag: null, id: null, classes: [], attrs: [], checked: false, not: [] };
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
      c.attrs.push(eq < 0 ? [body.trim(), null] : [body.slice(0, eq).trim(), body.slice(eq + 1).trim().replace(/^(["'])(.*)\1$/, "$2")]);
      i = end + 1;
    } else if (s.startsWith(":checked", i)) {
      c.checked = true;
      i += ":checked".length;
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
  const classes = n.className.split(/\s+/);
  if (c.classes.some((k) => !classes.includes(k))) return false;
  if (c.attrs.some(([k, v]) => !n.hasAttribute(k) || (v !== null && n.getAttribute(k) !== v))) return false;
  if (c.checked && !n.checked) return false;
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

// ---------- the page's API, answered by `routes` ----------
const calls = [];
let routes = {};
async function api(p, options = {}) {
  const method = options.method ?? "GET";
  calls.push({ method, path: p, body: options.body === undefined ? undefined : JSON.parse(options.body) });
  const answer = routes[`${method} ${p}`];
  if (answer === undefined) throw new Error(`404 Not Found: ${method} ${p}`);
  if (answer instanceof Error) throw answer;
  return JSON.parse(JSON.stringify(answer));
}
const posts = () => calls.filter((c) => c.method === "POST");

// ---------- the scripts, loaded as the page does ----------
const ui = path.join(__dirname, "..", "ui");
// The Undo a deleted agent offers keeps its offers in app.js's undoOffers.
const sandbox = Object.assign(loadApp({}, statement("const undoOffers =")), {
  document,
  Node,
  HTMLElement: Element,
  CSS: { escape: (s) => String(s) },
  state: { me: { profile: "boss" }, approvals: [] },
  api,
  toast: () => {},
  stamp: (ms) => new Date(ms).toISOString(),
  providerLabel: (p) => p,
  ACCESS_SHORT: { "read-only": "Read only", "workspace-write": "Edit files", full: "Full" },
  renderMarkdown: (text) => {
    const box = new Element("div");
    box.textContent = text;
    return box;
  },
  avatar: () => new Element("span"),
  setTimeout,
  clearTimeout,
  console,
});
const el = (...args) => sandbox.el(...args);

// Mount the factory's HTML fragments rather than duplicating their labels, roles and order.
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
function mount(tag, attr) {
  const start = index.indexOf(`<${tag} ${attr}`);
  const close = `</${tag}>`;
  const end = index.indexOf(close, start);
  assert.ok(start >= 0 && end > start, `missing ${tag} ${attr} in index.html`);
  const parents = [body];
  for (const part of index.slice(start, end + close.length).match(/<[^>]+>|[^<]+/g)) {
    if (!part.startsWith("<")) {
      parents.at(-1).append(part);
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
    parents.at(-1).append(node);
    if (!["br", "hr", "img", "input", "wbr"].includes(name) && !part.endsWith("/>")) parents.push(node);
  }
  assert.deepEqual(parents, [body]);
}
mount("section", 'class="card" aria-labelledby="factory-h"');
for (const id of ["factory-new-dialog", "factory-find-dialog", "factory-agent-dialog", "factory-catalog-dialog", "confirm-dialog"]) mount("dialog", `id="${id}"`);
const guardEnd = app.indexOf("]) guardDialog($(id));");
assert.ok(guardEnd >= 0, "app.js guards the page's dialogs");
const guarded = app.slice(0, guardEnd).split("for (const id of [").at(-1);
for (const [, id] of guarded.matchAll(/"(#[a-z-]+)"/g)) if ($(id)) sandbox.guardDialog($(id));
const confirmCancel = app.split(String.fromCharCode(10)).find((line) => line.includes('$("#confirm-cancel").addEventListener'));
assert.ok(confirmCancel, "app.js wires up Cancel in the confirmation dialog");
vm.runInContext(confirmCancel, sandbox, { filename: "app.js" });
for (const file of ["factory.js", "factory-share.js", "factory-work.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const F = vm.runInContext(
  `({ factoryState, loadFactory, loadFactoryCatalog, renderFactoryDeployments, renderFactoryEvaluate,
    renderFactoryReleases, refreshFactoryAgent, selectFactoryTab, factoryLastText, loadFactoryWork,
    renderFactoryDrift, renderFactoryImprove, factoryWatchBadge, onFactoryEvent })`,
  sandbox,
);

// Move both the page's request limit and its event batching timer without sleeping.
function factoryClock() {
  let now = 0;
  const timers = new Set();
  sandbox.setTimeout = (fn, ms) => {
    const timer = { fn, at: now + ms };
    timers.add(timer);
    return timer;
  };
  sandbox.clearTimeout = (timer) => timers.delete(timer);
  return async (ms) => {
    now += ms;
    for (const timer of timers) {
      if (timer.at > now) continue;
      timers.delete(timer);
      await timer.fn();
    }
    await new Promise((resolve) => setImmediate(resolve));
  };
}

// ---------- an agent ----------
const NAME = "ux-triage";
const AGENT = `/api/factory/agents/${NAME}`;
const route = { provider: "copilot", model: "claude-opus-5.5", effort: "max" };
const release = (version, folders, more = {}) => ({
  version, state: "released", created: "2025-05-02T10:00:00Z", signer: "boss", evaluation: "ev-1",
  repetitions: 3, folders, approvals: [], pending: [], ...more,
});
const agentWith = (more) => ({
  name: NAME, title: "Support triage", state: "active", active_version: "1.0.0",
  releases: [release("1.0.0", [])], deployments: [], evaluations: [], history: [],
  candidates: [route], left_out: [], ...more,
});
function open(agent, draft = { blueprint: { deploy: { folders: [] } } }, answers = {}) {
  F.factoryState.open = NAME;
  F.factoryState.agent = agent;
  F.factoryState.draft = draft;
  routes = { [`GET ${AGENT}`]: agent, [`GET /api/factory/drafts/${NAME}`]: draft, ...answers };
  calls.length = 0;
}
const form = () => $("#fpanel-deployments form");
const formError = () => $("#fpanel-deployments form .form-error");
const hint = (tail) => `It works in the folders you tick (and its own data folder). None ticked: ${tail}`;
const SHARED = [{ name: "reports", access: "read-only" }, { name: "ledger", access: "workspace-write" }];

async function smokeCheckCases() {
  const cases = ["R1", "R2", "R3"].map((requirement) => ({ requirement }));
  const evals = { cases, repetitions: 3, thresholds: { requirement_pass_rate: 0.667 } };
  const draft = { problems: [], blueprint: { evals } };
  const agent = agentWith({ state: "draft", active_version: null, releases: [] });
  const why = "smoke check: 1 run per case, can't be released; the gate needs at least 3 runs per case (2 of 3 per requirement)";
  open(agent, draft, {
    [`POST ${AGENT}/evaluations`]: { cases: 10, adversarial: 7, repetitions: 1, candidates: 1, runs: 10,
      tasks: 13, minutes: 5, slots: 1, worker: "eval", smoke_check: why },
  });
  await F.refreshFactoryAgent();
  assert.match($("#fpanel-overview").textContent, /Not evaluated yet/);
  assert.doesNotMatch($("#fpanel-overview").textContent, /3 runs each/);
  F.selectFactoryTab("evaluate");
  const reps = $("#factory-reps");
  assert.match($("#fpanel-evaluate").textContent, /at least 3 runs per case.*90%.*2 of 3/);
  assert.doesNotMatch($("#fpanel-evaluate").textContent, /smoke check/i);
  for (const n of ["2", "1"]) {
    reps.value = n;
    await fire(reps, "change");
    assert.match($("#fpanel-evaluate").textContent, /smoke check.*can't be released.*3 runs per case/i);
  }
  assert.deepStrictEqual(posts(), []);
  await fire($("#factory-estimate-btn"), "click");
  assert.deepStrictEqual(posts().map((p) => p.body), [{ confirm: false, repetitions: 1 }]);
  assert.ok($("#factory-estimate").textContent.includes(why));
  assert.ok(!$("#factory-run").disabled, "a smoke check can still run");
  reps.value = "3";
  await fire(reps, "change");
  assert.ok($("#factory-run").disabled);
  assert.doesNotMatch($("#fpanel-evaluate").textContent, /smoke check/i);
  routes[`POST ${AGENT}/evaluations`] = { cases: 10, adversarial: 7, repetitions: 3, candidates: 1, runs: 30,
    tasks: 39, minutes: 15, slots: 1, worker: "eval" };
  const pending = fire($("#factory-estimate-btn"), "click");
  reps.value = "1";
  await fire(reps, "change");
  await pending;
  assert.ok($("#factory-run").disabled, "the old estimate can't enable the new run count");
  assert.match($("#factory-estimate").textContent, /smoke check/);

  // The evaluation ends while the dialog is open. A deployment's canary isn't its result.
  const smoke = { id: "ev-2", started: "2026-12-22T10:00:00Z", build: "abc12345", repetitions: 1,
    state: "failed", gate: { passed: false, reasons: [why] }, done: 10, total: 10 };
  const canary = { ...smoke, id: "ev-3", canary: { version: "1.0.0" }, repetitions: 2, gate: { passed: true }, state: "passed" };
  routes[`GET ${AGENT}`] = { ...agent, evaluations: [canary, smoke] };
  routes["GET /api/factory/evaluations/ev-2"] = { ...smoke, by: "boss", verified: true, reason: why,
    thresholds: evals.thresholds, candidates: [route], adversarial: "v1", cases: [...cases, ...Array(7).fill({ attack: "test" })],
    runs: Array(10).fill({ state: "done", passed: true }) };
  await F.refreshFactoryAgent(false);
  assert.match($("#factory-report").textContent, /× 1 run × 1 model/);
  assert.match($("#factory-last").textContent, /1 run per case/);
  assert.match($("#factory-report").textContent, /smoke check, can't be released.*3 runs per case/i);
  assert.doesNotMatch($("#factory-report").textContent, /Gate passed/);
  assert.match($("#fpanel-overview").textContent, /smoke check.*3 cases, 1 run each/i);
  assert.doesNotMatch($("#fpanel-overview").textContent, /3 runs each/);
  assert.ok($("#fpanel-releases").textContent.includes(why));
  assert.strictEqual($("#factory-release-btn"), null);
  assert.strictEqual($("#factory-rel-eval"), null);

  // An earlier pass is still available, with its own count, not the smoke check's.
  const passed = { ...smoke, id: "ev-1", state: "passed", repetitions: 4, gate: { passed: true }, done: 40, total: 40 };
  routes[`GET ${AGENT}`] = agentWith({ evaluations: [smoke, passed], releases: [release("1.0.0", [], { repetitions: 4 })] });
  routes[`GET /api/factory/drafts/${NAME}`] = { problems: [], blueprint: { evals: { ...evals, cases: cases.slice(1) } } };
  await F.refreshFactoryAgent(false);
  assert.deepStrictEqual($("#factory-rel-eval").querySelectorAll("option").map((o) => o.value), ["ev-1"]);
  assert.match($("#factory-rel-eval").textContent, /4 runs per case/);
  assert.ok($("#fpanel-releases").textContent.includes(why));
  assert.match($("#fpanel-overview").textContent, /3 cases, 1 run each.*1\.0\.0.*4 runs per case/);
  routes["GET /api/factory/evaluations/ev-1"] = { ...routes["GET /api/factory/evaluations/ev-2"],
    ...passed, reason: null, recommended: route };
  const pick = $("#factory-report-pick");
  pick.value = "ev-1";
  await fire(pick, "change");
  assert.match($("#factory-report").textContent, /× 4 runs × 1 model.*Gate passed/);
  assert.match($("#fpanel-overview").textContent, /3 cases, 1 run each.*1\.0\.0.*4 runs per case/);
  await fire($("#factory-last-open"), "click");
  assert.match($("#factory-report").textContent, /× 1 run × 1 model/);
  routes[`GET ${AGENT}`] = agentWith({ evaluations: [passed] });
  await F.refreshFactoryAgent(false);
  assert.match($("#factory-last").textContent, /4 runs per case/);
  assert.match($("#fpanel-overview").textContent, /3 cases, 4 runs each/);
  assert.doesNotMatch($("#fpanel-releases").textContent, /smoke check/i);
  assert.ok(posts().every((p) => p.body.confirm === false), "only estimates were sent");

  open(agent, { blueprint: { evals: { repetitions: 3, thresholds: { requirement_pass_rate: 0.75 } } } });
  F.renderFactoryEvaluate();
  assert.match($("#fpanel-evaluate").textContent, /3 of 4.*smoke check.*4 runs per case/i);
  $("#factory-reps").value = "4";
  await fire($("#factory-reps"), "change");
  assert.doesNotMatch($("#fpanel-evaluate").textContent, /smoke check/i);
}

async function deploymentCases() {
  await smokeCheckCases();
  // No folder to offer, and its release names none: it says so before anything is clicked,
  // and Deploy is disabled; Enter in the form sends nothing either.
  open(agentWith({ choices: { folders: [] } }));
  F.renderFactoryDeployments();
  const none = $("#factory-dep-none");
  assert.ok(!none.hidden);
  assert.strictEqual(none.textContent, "You share no folders yet, and a deployment works in at least one: share one with proofkin share add NAME PATH --profile boss, then deploy it here.");
  assert.strictEqual(none.querySelector(".mono").textContent, "proofkin share add NAME PATH --profile boss");
  assert.ok($("#factory-deploy-btn").disabled);
  assert.strictEqual($("#factory-deploy-btn").getAttribute("aria-describedby"), "factory-dep-none");
  assert.strictEqual($("#fcfg-dep-folders-hint").textContent, hint("its release names none"));
  await fire(form(), "submit");
  assert.deepStrictEqual(posts(), []);

  // Folders offered, none ticked, and its release names none: refused before it sends, with
  // focus on the first folder; one ticked is sent.
  open(agentWith({ choices: { folders: SHARED } }));
  F.renderFactoryDeployments();
  assert.ok($("#factory-dep-none").hidden);
  assert.ok(!$("#factory-deploy-btn").disabled);
  assert.strictEqual($("#factory-deploy-btn").getAttribute("aria-describedby"), null);
  await fire(form(), "submit");
  assert.strictEqual(formError().textContent, "Tick at least one folder it works in: its release names none");
  const boxes = form().querySelectorAll('input[name="fcfg-dep-folders"]');
  assert.deepStrictEqual(boxes.map((b) => b.value), ["reports", "ledger"]);
  assert.strictEqual(document.activeElement, boxes[0]);
  assert.deepStrictEqual(posts(), []);
  boxes[1].checked = true;
  routes[`POST ${AGENT}/deployments`] = { version: "1.0.0", worker: NAME };
  await fire(form(), "submit");
  assert.strictEqual(formError().textContent, "");
  assert.deepStrictEqual(posts().map((c) => c.body), [{ version: "1.0.0", canary: true, start: true, folders: ["ledger"] }]);

  // Its folders aren't known (its draft doesn't parse): the route answers, in its words,
  // and Deploy can be clicked again.
  open(agentWith({}));
  F.renderFactoryDeployments();
  assert.ok($("#factory-dep-none").hidden);
  const refused = "ux-triage's release names no folders to work in: pick at least one folder you share";
  routes[`POST ${AGENT}/deployments`] = new Error(refused);
  await fire(form(), "submit");
  assert.deepStrictEqual(posts().map((c) => c.body), [{ version: "1.0.0", canary: true, start: true }]);
  assert.strictEqual(formError().textContent, refused);
  assert.ok(!$("#factory-deploy-btn").disabled);
  assert.strictEqual($("#factory-deploy-btn").textContent, "Deploy");
  assert.strictEqual(document.activeElement, $("#factory-deploy-btn"));

  // An upgrade doesn't tick a folder its deployment lost, unless it got it back since; what the
  // draft adds is ticked.
  const removed = (folder) => ({ folder, how: "removed", what: "no longer shared", at: "2025-05-02T10:00:00Z" });
  const deployment = { worker: NAME, version: "1.0.0", state: "running", folders: ["ledger"], followed: [removed("reports"), removed("ledger")] };
  const three = [...SHARED, { ...SHARED[0], name: "papers" }];
  open(agentWith({ choices: { folders: three }, deployments: [deployment] }), { blueprint: { deploy: { folders: ["reports", "ledger", "papers"] } } });
  F.renderFactoryDeployments();
  routes[`POST ${AGENT}/deployments`] = { version: "1.0.0", worker: NAME };
  await fire($("#factory-deploy-btn").closest("form"), "submit");
  assert.deepStrictEqual(posts().map((c) => c.body.folders), [["ledger", "papers"]]);

  // The hint names the folders the picked release names, and follows another pick.
  open(agentWith({ releases: [release("1.1.0", []), release("1.0.0", ["reports", "ledger"])], choices: { folders: [] } }));
  F.renderFactoryDeployments();
  const version = $("#factory-dep-version");
  assert.strictEqual(version.value, "1.0.0");
  assert.strictEqual($("#fcfg-dep-folders-hint").textContent, hint("the folders its release names (reports, ledger)"));
  assert.ok($("#factory-dep-none").hidden);
  assert.ok(!$("#factory-deploy-btn").disabled);
  version.value = "1.1.0";
  await fire(version, "change");
  assert.strictEqual($("#fcfg-dep-folders-hint").textContent, hint("its release names none"));
  assert.ok(!$("#factory-dep-none").hidden);
  assert.ok($("#factory-deploy-btn").disabled);

  // Evaluate shows how the last evaluation ended, until another starts, with the way to its
  // report (a deployment's canary isn't one of them).
  assert.strictEqual(F.factoryLastText({ state: "passed", recommended: route }), "Passed: it recommends copilot claude-opus-5.5 (max reasoning)");
  const failed = {
    id: "ev-2", state: "failed", running: false, started: "2025-05-02T09:00:00Z", finished: "2025-05-02T09:20:00Z",
    done: 9, total: 9, recommended: null, error: null, canary: null,
    gate: { passed: false, reasons: ["copilot claude-opus-5.5 (max reasoning): 67% of its runs passed; the gate needs 90%"] },
    gates: [{ candidate: route, passed: false, reasons: ["67% of its runs passed; the gate needs 90%"] }],
  };
  const canary = { ...failed, id: "ev-3", state: "passed", canary: { version: "1.0.0" } };
  const older = { ...failed, id: "ev-1", state: "passed", recommended: route };
  open(agentWith({ evaluations: [canary, failed, older] }), { blueprint: { evals: { repetitions: 3 }, deploy: { folders: [] } } });
  F.renderFactoryEvaluate();
  assert.strictEqual($("#fpanel-evaluate #factory-last-text").textContent, "Failed: 67% of its runs passed; the gate needs 90%");
  assert.match($("#factory-last").textContent, /Its last evaluation · 2025-05-02T09:20:00.000Z · ev-2/);
  assert.ok($("#factory-run"), "and its form, to start another");
  // Its report, even when another was picked under Evaluations.
  F.factoryState.reportPicked = true;
  F.factoryState.report = { id: "ev-1" };
  routes["GET /api/factory/evaluations/ev-2"] = new Error("its report isn't needed here");
  await fire($("#factory-last-open"), "click");
  assert.strictEqual(F.factoryState.reportPicked, false);
  assert.strictEqual($("#factory-report-pick").value, "ev-2");
  assert.ok(!$("#fpanel-reports").hidden);
  assert.strictEqual(document.activeElement, $("#ftab-reports"));
  F.factoryState.agent.evaluations.unshift({ ...failed, id: "ev-4", state: "running", running: true, done: 1, gates: [] });
  F.renderFactoryEvaluate();
  assert.strictEqual($("#factory-last"), null);
  assert.ok($("#factory-progress"));

  // Approving a release here redraws Deployments at once: no "Nothing to deploy yet" left
  // until the factory's event comes.
  const waiting = release("1.0.0", [], { state: "pending-approval", pending: [{ approver: "me" }] });
  open(agentWith({ state: "draft", active_version: null, releases: [waiting], choices: { folders: SHARED } }), null);
  sandbox.state.approvals = [{ id: "ap-1", title: "Release agent ux-triage 1.0.0?", text: "Its evaluation passed." }];
  F.selectFactoryTab("releases");
  F.renderFactoryReleases();
  F.renderFactoryDeployments();
  assert.strictEqual($("#factory-deploy-btn"), null);
  assert.match($("#fpanel-deployments").textContent, /Nothing to deploy yet/);
  routes[`GET ${AGENT}`] = agentWith({
    releases: [release("1.0.0", [], { approvals: [{ approver: "me", approved: true, at: "2025-05-02T10:01:00Z" }] })],
    choices: { folders: SHARED },
  });
  routes["POST /api/approvals/ap-1"] = {};
  const approve = $("#fpanel-releases [data-own-answer]").querySelectorAll("button").find((b) => b.textContent === "Approve");
  await fire(approve, "click");
  assert.deepStrictEqual(posts().map((c) => [c.path, c.body]), [["/api/approvals/ap-1", { approved: true, changes: false, note: "" }]]);
  assert.ok($("#fpanel-deployments #factory-deploy-btn"));
  assert.strictEqual($("#fpanel-releases [data-own-answer]"), null);
  assert.strictEqual(document.activeElement, $("#ftab-releases"));

  console.log("ok: the factory distinguishes smoke checks from releasable evaluations, the deploy form says why it can't deploy before it sends, and a sign-off redraws Deployments");
}

async function listCases() {
  const rowOf = (name) => $(`#factory-list [data-agent="${name}"]`);
  const nameOf = (button) => button.getAttribute("aria-labelledby").split(" ").map((id) => document.getElementById(id).textContent).join(" ");
  const aboutOf = (button) => document.getElementById(button.getAttribute("aria-describedby")).textContent;
  const lineOf = (name) => rowOf(name).querySelector(".sub").textContent;
  const at = "2025-05-02T10:00:00Z";
  const passed = { id: "ev-1", state: "passed", started: at, recommended: route };
  const agents = [
    agentWith({ name: "old-one", state: "retired", active_version: "0.3.0", evaluations: [passed] }),
    agentWith({ name: "fine", title: "Reads reports", evaluations: [{ ...passed, id: "ev-3", state: "cancelled", recommended: null }, passed] }),
    agentWith({ name: "failing", evaluations: [{ ...passed, id: "ev-2", state: "failed", recommended: null }, passed] }),
    agentWith({ name: "broken", state: "draft", active_version: null, releases: [], errors: 2, warnings: 1 }),
    agentWith({ name: "busy", state: "draft", active_version: null, releases: [], evaluations: [{ ...passed, state: "running", running: true, done: 3, total: 9 }] }),
    agentWith({ name: "older", state: "retired", active_version: null, releases: [] }),
  ];
  routes = { "GET /api/factory/agents": { agents }, "GET /api/factory/catalog": { entries: [{ name: "x", version: "1.0.0", publisher: "p", publisher_id: "peer-p" }] } };
  await F.loadFactory();

  // The title has its line; New agent (primary), Find an agent, then From peers with its
  // count, under it.
  assert.deepStrictEqual($("#factory-h").parentNode.children, [$("#factory-h")]);
  const actions = $("#factory-new-btn").parentNode;
  assert.deepStrictEqual(actions.children, [$("#factory-new-btn"), $("#factory-find-btn"), $("#factory-catalog-btn")]);
  assert.ok($("#factory-new-btn").matches(".btn.primary"));
  assert.ok(!$("#factory-find-btn").matches(".primary"));
  assert.ok(!$("#factory-catalog-btn").matches(".primary"));
  assert.strictEqual($("#factory-catalog-btn").textContent.trim(), "From peers");
  await F.loadFactoryCatalog();
  assert.strictEqual($("#factory-catalog-count").textContent, "1");
  assert.ok(!$("#factory-catalog-count").hidden);
  assert.strictEqual($("#factory-catalog-btn").getAttribute("aria-label"), "From peers, 1 release you haven't imported");

  // One button per agent opens it, named by its name and state; no separate Open.
  const top = $("#factory-list").children;
  assert.deepStrictEqual(top.map((li) => li.dataset.agent ?? li.className), ["fine", "failing", "broken", "busy", "factory-retired"]);
  for (const li of $("#factory-list").querySelectorAll("[data-agent]")) {
    const buttons = li.querySelectorAll("button");
    assert.strictEqual(buttons.length, 1, li.dataset.agent);
    assert.strictEqual(buttons[0].textContent.includes("Open"), false);
  }
  const fine = rowOf("fine").querySelector("button");
  assert.strictEqual(nameOf(fine), "fine Active");
  assert.deepStrictEqual(rowOf("fine").children, [fine], "the whole row is the button");
  assert.match(aboutOf(fine), /^Reads reports/);

  // Its line says what needs attention, or the release and recommended model; never "No problems".
  assert.strictEqual(lineOf("fine"), "Release 1.0.0 · recommended model: copilot claude-opus-5.5, max reasoning");
  assert.strictEqual(rowOf("fine").querySelectorAll(".badge").length, 0, "its line names the release");
  assert.strictEqual(lineOf("failing"), "Evaluation failed: open it to see why");
  assert.strictEqual(rowOf("failing").querySelector(".badge").textContent, "Release 1.0.0");
  assert.strictEqual(lineOf("broken"), "2 blueprint errors · Not evaluated yet: open it to evaluate it");
  assert.strictEqual(lineOf("busy"), "Evaluating · 3 of 9 runs done");
  assert.ok(rowOf("failing").querySelector(".sub").matches(".attention"));
  assert.ok(!rowOf("fine").querySelector(".sub").matches(".attention"));
  assert.doesNotMatch($("#factory-list").textContent, /No problems/);

  // Retired agents: collapsed under Retired (N), after the others, open as the owner left it.
  const group = () => $("#factory-list .factory-retired details");
  assert.strictEqual(group().querySelector("summary").textContent, "Retired (2)");
  assert.ok(!group().open);
  assert.deepStrictEqual(group().querySelectorAll("[data-agent]").map((li) => li.dataset.agent), ["old-one", "older"]);
  assert.strictEqual(lineOf("old-one"), "Last release 0.3.0");
  group().querySelector("summary").focus();
  group().open = true;
  await fire(group(), "toggle");
  await F.loadFactory();
  assert.ok(group().open);
  assert.strictEqual(document.activeElement, group().querySelector("summary"));
  group().open = false;
  await fire(group(), "toggle");

  // A redraw keeps focus on the agent it was on, into Retired if that's where it went.
  const before = rowOf("fine").querySelector("button");
  before.focus();
  await F.loadFactory();
  assert.notStrictEqual(rowOf("fine").querySelector("button"), before);
  assert.strictEqual(document.activeElement, rowOf("fine").querySelector("button"));
  agents[1] = { ...agents[1], state: "retired" };
  await F.loadFactory();
  assert.ok(group().open);
  assert.strictEqual(document.activeElement, rowOf("fine").querySelector("button"));
  assert.ok(group().contains(document.activeElement));

  // Retired while its dialog is open: closing it goes back to its row, opening Retired.
  group().open = false;
  await fire(group(), "toggle");
  const failing = rowOf("failing").querySelector("button");
  routes["GET /api/factory/agents/failing"] = agents[2];
  routes["GET /api/factory/drafts/failing"] = { problems: [], blueprint: { deploy: { folders: [] } } };
  routes["GET /api/factory/evaluations/ev-2"] = new Error("its report isn't needed here");
  await fire(failing, "click");
  assert.ok($("#factory-agent-dialog").open);
  assert.strictEqual(F.factoryState.open, "failing");
  agents[2] = { ...agents[2], state: "retired" };
  await F.loadFactory();
  $("#factory-agent-dialog").close();
  assert.ok(group().open);
  assert.strictEqual(document.activeElement, rowOf("failing").querySelector("button"));

  // A confirmed evaluation returns before the first run. The list and dialog follow
  // its progress and the reason it stopped, even with another event in the same batch.
  const advance = factoryClock();
  const evaluation = { id: "ev-5", started: at, build: "abc", state: "running", running: true, done: 0, total: 3, repetitions: 3 };
  const evaluating = { ...evaluation, name: NAME, state: "evaluating", cases: [], candidates: [route], runs: [] };
  const show = (a) => {
    routes[`GET ${AGENT}`] = a;
    routes["GET /api/factory/agents"] = { agents: [a] };
  };
  show(agentWith({}));
  routes[`GET /api/factory/drafts/${NAME}`] = { problems: [], blueprint: { deploy: { folders: [] } } };
  await F.loadFactory();
  await fire(rowOf(NAME).querySelector("button"), "click");
  F.selectFactoryTab("evaluate");
  routes[`POST ${AGENT}/evaluations`] = { runs: 3, cases: 1, adversarial: 0, repetitions: 3, candidates: 1, tasks: 3, minutes: 2, slots: 1, worker: "eval" };
  await fire($("#factory-estimate-btn"), "click");
  assert.strictEqual(posts().at(-1).body.confirm, false);
  show(agentWith({ activity: "evaluating", evaluations: [evaluation] }));
  routes[`POST ${AGENT}/evaluations`] = evaluating;
  routes["GET /api/factory/evaluations/ev-5"] = evaluating;
  const run = $("#factory-run");
  await fire(run, "click");
  assert.strictEqual(posts().at(-1).body.confirm, true);
  assert.ok(!sandbox.buttonBusy(run));
  await advance(0);
  assert.match(lineOf(NAME), /Evaluating.*model is still working/);
  assert.match($("#fpanel-evaluate").textContent, /model is still working/);
  assert.ok($("#factory-cancel"));
  assert.match($("#factory-report").textContent, /gate is decided when it ends/);
  sandbox.applyEvent({ type: "factory", agent: NAME, evaluation: "ev-5", state: "evaluating", done: 2, total: 3 });
  assert.strictEqual(Number($("#factory-progress").value), 2);
  assert.match($("#factory-progress-text").textContent, /2 of 3 runs done.*3 runs per case/);
  const reason = "the evaluation worker stopped";
  const ended = { ...evaluation, state: "failed", running: false, error: reason, gate: { passed: false, reasons: [] } };
  show(agentWith({ evaluations: [ended] }));
  routes["GET /api/factory/evaluations/ev-5"] = { ...evaluating, ...ended, reason };
  sandbox.applyEvent({ type: "factory", agent: NAME, evaluation: "ev-5", state: "failed", reason });
  sandbox.applyEvent({ type: "factory", agent: "another" });
  await advance(250);
  assert.ok(lineOf(NAME).includes(reason));
  assert.ok($("#factory-report").textContent.includes(reason));
  assert.ok($("#factory-last-text").textContent.includes(reason));
  assert.ok($("#factory-run"));

  // A tab hidden for the duration of a job can miss both events. The list
  // refresh on reconnect must catch up the open dialog too.
  show(agentWith({ activity: "evaluating", evaluations: [evaluation] }));
  routes["GET /api/factory/evaluations/ev-5"] = evaluating;
  await F.loadFactory();
  assert.ok($("#factory-cancel"));
  show(agentWith({ evaluations: [ended] }));
  routes["GET /api/factory/evaluations/ev-5"] = { ...evaluating, ...ended, reason };
  await F.loadFactory();
  assert.ok(!$("#factory-cancel"));
  assert.ok($("#factory-last-text").textContent.includes(reason));

  // An event's refresh that overtakes the reconnect's still catches up the open dialog.
  show(agentWith({ activity: "evaluating", evaluations: [evaluation] }));
  routes["GET /api/factory/evaluations/ev-5"] = evaluating;
  await F.loadFactory();
  assert.ok($("#factory-cancel"));
  show(agentWith({ evaluations: [ended] }));
  routes["GET /api/factory/evaluations/ev-5"] = { ...evaluating, ...ended, reason };
  assert.deepStrictEqual(await Promise.all([F.loadFactory(), F.loadFactory(false)]), [false, true]);
  assert.ok(!$("#factory-cancel"), "the overtaken catch-up is done by the read that won");

  // A deployment's canary going on in the background leaves the evaluation being set up as it is.
  const canary = { ...evaluation, id: "ev-6", canary: { version: "1.0.0" } };
  const reps = $("#factory-reps");
  reps.value = "5";
  for (const done of [1, 2]) {
    show(agentWith({ evaluations: [{ ...canary, done }, ended] }));
    sandbox.applyEvent({ type: "factory", agent: NAME, evaluation: "ev-6", state: "running", done, total: 3 });
    await advance(250);
    assert.strictEqual(F.factoryState.agent.evaluations[0].done, done);
    assert.strictEqual($("#factory-reps"), reps);
    assert.strictEqual(reps.value, "5");
  }
  assert.match($("#factory-report-pick").textContent, /canary of 1\.0\.0/, "Evaluations follows it");
  $("#factory-agent-dialog").close();

  // A failed draft can be dismissed from its row: a refusal keeps it, and it leaves the list
  // with nothing to undo. One still being drafted has no button.
  const toasts = [];
  sandbox.toast = (text) => toasts.push(text);
  routes["GET /api/factory/agents"] = { agents: [
    { name: "ask", state: "failed", reason: "the model stopped" }, { name: "wip", state: "drafting" },
  ] };
  await F.loadFactory();
  assert.strictEqual(rowOf("wip").querySelector("button"), null);
  const dismiss = rowOf("ask").querySelector("button");
  assert.strictEqual(dismiss.textContent, "Dismiss");
  assert.strictEqual(dismiss.getAttribute("aria-label"), "Dismiss the failed draft ask");
  routes["DELETE /api/factory/drafts/ask"] = new Error("ask is being drafted");
  await fire(dismiss, "click");
  assert.deepStrictEqual(toasts, ["ask is being drafted"]);
  assert.ok(rowOf("ask"));
  routes["DELETE /api/factory/drafts/ask"] = { name: "ask", by: "boss", at, undo_ms: 0, undo_until: null };
  await fire(dismiss, "click");
  assert.strictEqual(rowOf("ask"), null);
  assert.strictEqual($('#factory-list [data-agent-removed="ask"]'), null, "there is nothing to undo");
  assert.strictEqual(document.activeElement, $("#factory-new-btn"));

  console.log("ok: the factory card's actions sit under its title, one button opens each agent, its line says what needs attention, and retired agents are collapsed last");
}

async function catalogCases() {
  const dialog = $("#factory-catalog-dialog");
  const label = (n) => n.getAttribute("aria-label") ?? n.id;
  const subOf = (n) => n.querySelectorAll(".sub").map((s) => s.textContent);
  const entries = [
    { name: "summarizer", version: "2.0.0", publisher: "reviewer", publisher_id: "peer-reviewer", description: "Summarizes reports",
      access: "read-only", eval_summary: { pass_rate: 0.9, cases: 4, adversarial_passed: true } },
    { name: "fixer", version: "1.1.0", publisher: "alice", publisher_id: "peer-alice", description: "Fixes failing tests",
      access: "workspace-write", eval_summary: { pass_rate: 1, cases: 2, adversarial_passed: false }, here: "imported" },
  ];
  const agents = [
    agentWith({ name: "shared-one", title: "Reads reports", publication: { peers: ["reviewer", "alice"], versions: ["1.0.0"] },
      choices: { peers: ["reviewer", "alice"] } }),
    agentWith({ name: "two-releases", publication: { peers: ["reviewer"], versions: ["1.0.0", "1.1.0"] } }),
    agentWith({ name: "private" }),
    agentWith({ name: "unpublished", publication: { peers: [], versions: [] } }),
    agentWith({ name: "orphaned", publication: { peers: [], versions: ["0.9.0"] } }),
    agentWith({ name: "from-alice", state: "imported", imported: { publisher: "alice", publisher_id: "peer-alice", versions: [] } }),
  ];
  routes = {
    "GET /api/factory/agents": { agents },
    "GET /api/factory/catalog": { entries },
    "GET /api/factory/agents/shared-one": agents[0],
    "GET /api/factory/drafts/shared-one": { problems: [], blueprint: { deploy: { folders: [] } } },
  };
  await F.loadFactory();

  // From peers opens Agents from peers, at Close.
  await fire($("#factory-catalog-btn"), "click");
  assert.ok(dialog.open);
  assert.strictEqual(document.activeElement, $("#factory-catalog-close"));
  assert.strictEqual(document.getElementById(dialog.getAttribute("aria-labelledby")).textContent, "Agents from peers");
  assert.deepStrictEqual(dialog.querySelectorAll("h3").map((h) => h.textContent), ["Published to you", "Shared by you"]);
  for (const part of dialog.querySelectorAll("section")) {
    assert.strictEqual(document.getElementById(part.getAttribute("aria-labelledby")).localName, "h3");
  }

  // Published to you, as before: what each is for, the access it asks, its evaluation on its
  // publisher's accounts, and Import (after its report choice) for what isn't imported yet.
  const summarizer = $('#factory-catalog-list [data-entry="peer-reviewer/summarizer@2.0.0"]');
  assert.strictEqual(summarizer.querySelector(".role").textContent, "Summarizes reports");
  assert.match(summarizer.textContent, /Read only access/);
  assert.match(subOf(summarizer)[0], /^90% of its own runs passed on reviewer's accounts · 4 cases of its own · the built-in attacks resisted$/);
  assert.strictEqual(label(summarizer.querySelector("button")), "Import summarizer 2.0.0 from reviewer");
  const fixer = $('#factory-catalog-list [data-entry="peer-alice/fixer@1.1.0"]');
  assert.match(fixer.textContent, /Edit files access/);
  assert.strictEqual(fixer.querySelector("button"), null);
  assert.match(fixer.textContent, /You imported it/);

  // Shared by you: your agents published to peers, with their releases and to whom; not
  // what you don't publish or imported.
  const shared = () => $("#factory-catalog-shared");
  assert.deepStrictEqual(shared().children.map((li) => li.dataset.shared), ["shared-one", "two-releases", "orphaned"]);
  const one = $('#factory-catalog-shared [data-shared="shared-one"]');
  assert.strictEqual(one.querySelector(".role").textContent, "Reads reports");
  assert.deepStrictEqual(subOf(one), ["Release 1.0.0 to reviewer, alice"]);
  assert.deepStrictEqual(subOf($('#factory-catalog-shared [data-shared="two-releases"]')), ["Releases 1.0.0, 1.1.0 to reviewer"]);
  assert.deepStrictEqual(subOf($('#factory-catalog-shared [data-shared="orphaned"]')), ["Release 0.9.0 to no peer: none on your allowlist has it now"]);

  // The keyboard goes Close, then each release's report choice before its Import, then each
  // shared agent's Change sharing.
  assert.deepStrictEqual(dialog.querySelectorAll("button, input, select, textarea, a, summary, [tabindex]").map(label), [
    "factory-catalog-close", summarizer.querySelector("input").id, "Import summarizer 2.0.0 from reviewer",
    "Change sharing of shared-one", "Change sharing of two-releases", "Change sharing of orphaned",
  ]);
  assert.strictEqual(summarizer.querySelector("label").getAttribute("for"), summarizer.querySelector("input").id);

  // A redraw of the factory's list or of the catalog keeps focus on the agent it was on.
  const change = (name) => $(`#factory-catalog-shared [data-shared="${name}"] button`);
  const before = change("two-releases");
  before.focus();
  await F.loadFactory();
  assert.notStrictEqual(change("two-releases"), before);
  assert.strictEqual(document.activeElement, change("two-releases"));
  await F.loadFactoryCatalog();
  assert.strictEqual(document.activeElement, change("two-releases"));
  // Unpublished meanwhile: it leaves the list and focus goes to Close.
  agents[1] = { ...agents[1], publication: null };
  await F.loadFactory();
  assert.strictEqual(change("two-releases"), null);
  assert.strictEqual(document.activeElement, $("#factory-catalog-close"));

  // Change sharing opens the agent at Share; closing it goes back to From peers.
  await fire(change("shared-one"), "click");
  assert.ok(!dialog.open);
  assert.ok($("#factory-agent-dialog").open);
  assert.strictEqual(F.factoryState.open, "shared-one");
  assert.strictEqual(F.factoryState.tab, "share");
  assert.strictEqual(document.activeElement, $("#ftab-share"));
  assert.match($("#fpanel-share").textContent, /Published: 1\.0\.0 to reviewer, alice\./);
  $("#factory-agent-dialog").close();
  assert.strictEqual(document.activeElement, $("#factory-catalog-btn"));

  // The empty states say how an agent gets here and how to share yours.
  entries.length = 0;
  agents.splice(0, agents.length, agentWith({ name: "private" }));
  await F.loadFactory();
  await fire($("#factory-catalog-btn"), "click");
  assert.strictEqual($("#factory-catalog-list").textContent,
    "No peer publishes an agent to you right now. One shows here once a peer chooses Share on it and publishes it to you, while you're both connected.");
  assert.strictEqual($("#factory-catalog-shared").textContent,
    "You share no agent yet. To share one, open it in the Agent factory, choose Share and publish a release to peers on your allowlist: they see it under Agents from peers while you're connected.");
  assert.deepStrictEqual(dialog.querySelectorAll("button").map(label), ["factory-catalog-close"]);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
  assert.strictEqual(document.activeElement, $("#factory-catalog-btn"));

  console.log("ok: Agents from peers lists what peers publish to you and what you share, with empty states that say what to do, in keyboard order");
}

async function improveCases() {
  const at = "2026-03-02T10:00:00Z";
  const toasts = [];
  sandbox.toast = (text) => toasts.push(text);
  const runsOpened = [];
  sandbox.openRun = (id) => runsOpened.push(id);
  const puts = () => calls.filter((c) => c.method === "PUT").map((c) => [c.path, c.body]);
  const estimate = {
    model_calls: 0, days: 30, failed_tasks: 2, drift_incidents: 1, observations_a_week: 1,
    runs_per_regression_case: 3, drift_tasks_a_day: 2, drift_tasks_per_case_a_day: 1, tasks_per_day: 40,
    text: "It makes no model calls: it reads records. It would have observed 3 failures in the last 30 days.",
  };
  const unwatched = { state: "unwatched", monitoring: false, drift: "off", open: 0, observations: 0, text: "Nothing watches its real failures" };
  const observations = [
    { id: "O2", kind: "drift-incident", happened: at, observed: at, version: "1.0.0", summary: "Its drift run failed E1",
      evidence: { evaluation: "ev-7", own: { passed: 2, total: 3 }, failed_cases: ["E1"], link: "/api/factory/evaluations/ev-7" },
      regression: [{ id: "O2-R1", from_case: "E1", requirement: "R1", expect: ["contains"], todo: "Ask E1 from another angle" }] },
    { id: "O1", kind: "failed-task", happened: at, observed: at, version: "1.0.0", summary: "A task failed 1 of its 2 checks",
      evidence: { worker: NAME, task_id: 7, run: "run-9", attempts: 2, checks: { passed: 1, total: 2 }, secs: 40, model: "copilot:gpt-5" },
      regression: [{ id: "O1-R1", todo: "Write the input it failed on" }] },
  ];
  const watching = { state: "attention", monitoring: true, drift: "off", open: 2, observations: 2, last_observed: at, text: "2 observed failures have no proposal" };
  const on = { enabled: true, since: at, by: "boss", accepted: estimate, total: 2, observations };

  // The list says when failures wait to be reviewed, and nothing for an agent never released.
  assert.strictEqual(F.factoryWatchBadge(agentWith({ watch_status: watching })).textContent, "2 failures to review");
  assert.strictEqual(F.factoryWatchBadge(agentWith({ watch_status: unwatched })).textContent, "Not watched");
  assert.strictEqual(F.factoryWatchBadge(agentWith({ watch_status: unwatched, active_version: null })), null);
  assert.strictEqual(F.factoryWatchBadge(agentWith({})), null);

  // Failure monitoring is off: turning it on shows its budget impact first and changes nothing.
  open(agentWith({ watch_status: unwatched, monitoring: { enabled: false, total: 0, observations: [] } }), null, {
    [`PUT ${AGENT}/monitoring`]: { enabled: false, confirm_needed: true, estimate, watch_status: unwatched },
  });
  F.renderFactoryDrift();
  F.renderFactoryImprove();
  assert.match($("#factory-watch-status").textContent, /Not watched.*Nothing watches its real failures/);
  assert.match($("#factory-observations-box").textContent, /Failure monitoring is off/);
  await fire($("#factory-observations-turn-on"), "click");
  assert.strictEqual(document.activeElement, $("#factory-monitoring-show"));
  await fire($("#factory-monitoring-show"), "click");
  assert.deepStrictEqual(puts(), [[`${AGENT}/monitoring`, { enabled: true }]]);
  assert.strictEqual($("#factory-monitoring-impact").textContent, estimate.text);
  assert.match($("#factory-monitoring").textContent, /None: it only reads records/);
  assert.match($("#factory-monitoring").textContent, /3 more runs in every evaluation of a proposal, and 1 more drift task a day \(now 2 a day, of a budget of 40\)/);
  assert.strictEqual(document.activeElement, $("#factory-monitoring-on"));
  // Cancel sends nothing more.
  await fire($("#factory-monitoring-cancel"), "click");
  assert.strictEqual(puts().length, 1);
  assert.strictEqual($("#factory-monitoring-impact"), null);
  assert.strictEqual(document.activeElement, $("#factory-monitoring-show"));
  // Turn on sends the confirmation; what it observed shows under Improve.
  await fire($("#factory-monitoring-show"), "click");
  routes[`PUT ${AGENT}/monitoring`] = new Error("the factory's store is busy: try again");
  await fire($("#factory-monitoring-on"), "click");
  assert.strictEqual($("#factory-monitoring .form-error").textContent, "the factory's store is busy: try again");
  assert.strictEqual($("#factory-monitoring-on").textContent, "Turn on monitoring");
  assert.strictEqual(document.activeElement, $("#factory-monitoring-on"));
  // An estimate that changed since it was shown is shown again to accept, and nothing turns on.
  const changed = { ...estimate, failed_tasks: 3, text: "It would have observed 4 failures in the last 30 days." };
  routes[`PUT ${AGENT}/monitoring`] = { enabled: false, confirm_needed: true, estimate: changed, watch_status: unwatched };
  await fire($("#factory-monitoring-on"), "click");
  assert.deepStrictEqual(puts().slice(-1), [[`${AGENT}/monitoring`, { enabled: true, confirm: true, estimate }]]);
  assert.strictEqual($("#factory-monitoring-impact").textContent, changed.text);
  assert.match($("#factory-monitoring .form-error").textContent, /changed since you saw it/);
  assert.strictEqual(document.activeElement, $("#factory-monitoring-on"));
  routes[`PUT ${AGENT}/monitoring`] = { enabled: true, confirm_needed: false, estimate: changed, watch_status: watching };
  routes[`GET ${AGENT}`] = agentWith({ watch_status: watching, monitoring: on, evaluations: [{ id: "ev-7", build: "b", started: at, state: "failed" }] });
  await fire($("#factory-monitoring-on"), "click");
  assert.deepStrictEqual(puts().slice(-1), [[`${AGENT}/monitoring`, { enabled: true, confirm: true, estimate: changed }]]);
  assert.strictEqual(toasts.at(-1), `Failure monitoring of ${NAME} is on: 2 failures observed so far`);
  assert.strictEqual(document.activeElement, $("#factory-monitoring-off"));
  assert.match($("#factory-monitoring").textContent, /The budget impact you accepted: It makes no model calls/);
  assert.match($("#factory-watch-status").textContent, /Needs you.*2 observed failures have no proposal/);

  // Each observation: its evidence and its drafted regression cases; a drift run opens under
  // Evaluations, a failed task is named by its worker's task.
  const items = $("#factory-observations").children;
  assert.deepStrictEqual(items.map((li) => li.dataset.observation), ["O2", "O1"]);
  assert.match(items[0].textContent, /Failing casesE1/);
  assert.match(items[0].textContent, /O2-R1 \(R1\), from case E1, checks contains: Ask E1 from another angle/);
  assert.match(items[1].textContent, /Task#7 of run run-9/);
  assert.match(items[1].textContent, /Checks passed1 of 2/);
  // A failed plan step's evidence opens as its run.
  await fire(items[1].querySelector(".factory-release-details button"), "click");
  assert.deepStrictEqual(runsOpened, ["run-9"]);
  routes["GET /api/factory/evaluations/ev-7"] = new Error("its report isn't needed here");
  await fire(items[0].querySelector(".factory-release-details button"), "click");
  assert.strictEqual($("#factory-report-pick").value, "ev-7");
  assert.strictEqual(document.activeElement, $("#ftab-reports"));

  // Ticked observations go with the improvement, and its proposal is drawn.
  F.selectFactoryTab("improve");
  const proposal = {
    id: "imp-2", at, by: "boss", basis: "1.0.0", build: "c0ffee", observations: ["O1"], unwritten: ["O1-R1"], regression: ["O2-R1"],
    diff: ["+ Quote the source"], instructions: [], failures: [], tasks: [], errors: 0, warnings: 0, provenance: {},
    evaluation: { id: "ev-8", build: "c0ffee", state: "passed", started: at, gate: { passed: true } },
    comparison: {
      verdict: "better", text: "It passed 3 of its cases where 1.0.0 passed 2.",
      active: { evaluation: "ev-6", build: "a", version: "1.0.0", state: "passed", gate: true, model: "copilot:gpt-5", own: { passed: 2, total: 3 }, adversarial: { passed: 4, total: 4 } },
      proposal: { evaluation: "ev-8", build: "c0ffee", state: "passed", gate: true, model: "copilot:gpt-5", own: { passed: 3, total: 3 }, adversarial: { passed: 4, total: 4 } },
      cases: [{ case: "E1", active: { passed: 0, total: 1 }, proposal: { passed: 1, total: 1 }, change: "improved" },
        { case: "O2-R1", proposal: { passed: 1, total: 1 }, change: "added" }],
    },
  };
  const ev8 = { id: "ev-8", build: "c0ffee", started: at, finished: at, state: "passed", gate: { passed: true } };
  const improved = agentWith({ watch_status: { ...watching, open: 1 }, monitoring: { ...on, observations: [observations[0], { ...observations[1], proposal: "imp-2" }] },
    evaluations: [ev8], proposals: [proposal], improvement: { state: "ready", proposal_id: "imp-2", evaluation_id: "ev-8" } });
  const advance = factoryClock();
  $("#factory-agent-dialog").showModal();
  routes[`POST ${AGENT}/improvements`] = { name: NAME, state: "improving" };
  const writing = { ...routes[`GET ${AGENT}`], activity: "improving", improvement: { state: "improving" } };
  routes[`GET ${AGENT}`] = writing;
  routes["GET /api/factory/agents"] = { agents: [writing] };
  $("#fobs-O1").checked = true;
  await fire($("#fobs-O1"), "change");
  await fire($("#fpanel-improve form"), "submit");
  assert.deepStrictEqual(posts().map((c) => [c.path, c.body]), [[`${AGENT}/improvements`, { cases: [], evaluate: true, observations: ["O1"] }]]);
  assert.ok(!sandbox.buttonBusy($("#factory-improve-btn")));
  await advance(0);
  assert.match($("#factory-list").textContent, /Improving.*model is still working/);
  assert.match($("#factory-improve-progress").textContent, /Improving.*model is still working/);
  assert.ok($("#fpanel-improve form").hidden);
  const failure = { state: "failed", reason: "the model could not write a proposal" };
  const stopped = { ...writing, activity: null, improvement: failure };
  routes[`GET ${AGENT}`] = stopped;
  routes["GET /api/factory/agents"] = { agents: [stopped] };
  await F.loadFactory(); // Reconnected after missing the failure event.
  assert.ok($("#factory-list").textContent.includes(failure.reason));
  assert.ok($("#factory-improve-progress").textContent.includes(failure.reason));
  assert.ok(!$("#fpanel-improve form").hidden && $("#fobs-O1").checked, "a retry keeps the selected evidence");
  routes[`GET ${AGENT}`] = writing;
  routes["GET /api/factory/agents"] = { agents: [writing] };
  await fire($("#fpanel-improve form"), "submit");
  await advance(0);
  routes[`GET ${AGENT}`] = improved;
  routes["GET /api/factory/agents"] = { agents: [improved] };
  sandbox.applyEvent({ type: "factory", agent: NAME, improvement: NAME, ...improved.improvement });
  await advance(250);
  assert.match($("#factory-list").textContent, /Last proposal: imp-2/);
  assert.match($("#factory-list").textContent, /Evaluation passed/);
  assert.ok(!$("#fpanel-improve form").hidden);
  assert.deepStrictEqual([...F.factoryState.observationsPicked], []);
  assert.ok(!$("#fobs-O1").checked);
  const item = $('#factory-proposals [data-proposal="imp-2"]');
  assert.match(item.querySelector(".sub").textContent, /from observed failure O1/);
  assert.match(item.textContent, /Still yours to write under Configure \(a failed task's text isn't kept\): O1-R1/);
  const comparison = item.querySelector("[data-comparison]");
  assert.match(comparison.textContent, /Better/);
  assert.match(comparison.textContent, /1\.0\.0, evaluation ev-6: 2 of 3 of its cases passed/);
  assert.deepStrictEqual(comparison.querySelectorAll("tbody tr").map((tr) => tr.children.map((c) => c.textContent)),
    [["E1", "0 of 1", "1 of 1", "Improved"], ["O2-R1", "none", "1 of 1", "Added"]]);
  await fire($('[data-observation="O1"]').querySelectorAll("button").find((b) => b.textContent === "Proposed in imp-2"), "click");
  assert.strictEqual(document.activeElement, $("#fprop-imp-2"));

  // Release it for sign-off picks its evaluation in the release form: nothing is released
  // until its owner sends that form.
  calls.length = 0;
  await fire($("#fprop-imp-2-release"), "click");
  assert.strictEqual($("#factory-rel-eval").value, "ev-8");
  assert.match($("#factory-rel-eval").querySelector("option[selected]").textContent, /improvement imp-2/);
  assert.strictEqual(document.activeElement, $("#factory-rel-eval"));
  assert.deepStrictEqual(posts(), []);

  // Declining: a note, the refusal in the server's words, then declined. What runs stays, and
  // its evaluation isn't offered for release any more.
  F.selectFactoryTab("improve");
  await fire($("#fprop-imp-2-decline"), "click");
  const note = $("#fprop-imp-2-note");
  assert.strictEqual(document.activeElement, note);
  note.value = "Not the change I want";
  await fire(note, "input");
  // A refresh while the form is open keeps it and what was typed.
  routes[`GET ${AGENT}`] = { ...improved, proposals: [{ ...proposal, evaluation: { ...proposal.evaluation, finished: at } }] };
  await F.refreshFactoryAgent(false);
  assert.strictEqual($("#fprop-imp-2-note").value, "Not the change I want");
  assert.strictEqual(document.activeElement, $("#fprop-imp-2-note"));
  const refusal = "proposal imp-2 is release 1.1.0 of ux-triage, waiting for its sign-offs: reject that release instead";
  routes[`POST ${AGENT}/proposals/imp-2/decline`] = new Error(refusal);
  await fire($("#fprop-imp-2-confirm").closest("form"), "submit");
  assert.strictEqual($("#fprop-imp-2-error").textContent, refusal);
  assert.strictEqual($("#fprop-imp-2-confirm").textContent, "Decline proposal");
  assert.strictEqual($("#fprop-imp-2-note").value, "Not the change I want");
  const declined = { ...proposal, declined: { at, by: "boss", note: "Not the change I want", restored: true } };
  routes[`POST ${AGENT}/proposals/imp-2/decline`] = declined;
  routes[`GET ${AGENT}`] = { ...improved, proposals: [declined] };
  await fire($("#fprop-imp-2-confirm").closest("form"), "submit");
  assert.deepStrictEqual(posts().map((c) => [c.path, c.body]).slice(-1), [[`${AGENT}/proposals/imp-2/decline`, { note: "Not the change I want" }]]);
  assert.strictEqual(toasts.at(-1), `Declined imp-2 of ${NAME}: what runs didn't change`);
  const after = $('#factory-proposals [data-proposal="imp-2"]');
  assert.strictEqual(after.querySelector(".tag").textContent, "Declined");
  assert.match(after.textContent, /Declined .* by boss: Not the change I want\. Its draft went back to the one it replaced; what runs didn't change/);
  assert.strictEqual($("#fprop-imp-2-decline"), null);
  assert.strictEqual($("#fprop-imp-2-release"), null);
  assert.strictEqual(document.activeElement, $("#fprop-imp-2"));
  assert.ok(!$("#fpanel-releases").textContent.includes("improvement imp-2"));
  // The same build proposed again, and not declined, is offered again, as the server releases it.
  F.factoryState.agent = { ...F.factoryState.agent, proposals: [declined, { ...proposal, id: "imp-3" }] };
  F.renderFactoryReleases();
  assert.match($("#factory-rel-eval").textContent, /improvement imp-3/);
  F.factoryState.agent = { ...F.factoryState.agent, proposals: [declined] };
  F.renderFactoryReleases();
  // Nothing was released, deployed or rolled back on the way.
  assert.deepStrictEqual(calls.filter((c) => c.method !== "GET" && !c.path.endsWith("/decline")), []);

  // A released proposal can't be declined: its release is rolled back instead.
  open(agentWith({ releases: [release("1.1.0", [], { build: "c0ffee" })], proposals: [proposal], evaluations: [ev8] }));
  F.renderFactoryImprove();
  assert.strictEqual($('[data-proposal="imp-2"] .tag').textContent, "Released as 1.1.0");
  assert.strictEqual($("#fprop-imp-2-decline"), null);
  assert.match($('[data-proposal="imp-2"]').textContent, /its canary runs first, and you can roll back/);

  console.log("ok: the factory shows watch status, monitoring's budget impact before it turns on, observed failures with their evidence, and proposals to compare, decline or send to release sign-off");
  }

async function reuseCases() {
  const words = (n) => n.textContent.replace(/\s+/g, " ").trim();
  const items = (box) => box.querySelectorAll("[data-match]");
  const itemOf = (box, key) => box.querySelector(`[data-match="${key}"]`);
  const buttonOf = (n) => n.querySelector(".worker-actions button");
  const lines = (n) => n.querySelectorAll("li").map(words);
  const needs = ["Answer the question first", "Cite the file and line behind every claim"];
  const evidence = (more = {}) => ({
    evaluation: "ev-7", signer: "boss", here: true, pass_rate: 0.95, cases: 4, adversarial: { passed: 3, total: 3 },
    model: "copilot claude-opus-5.5 (max reasoning)", finished: "2026-11-24T09:30:00Z", ...more,
  });
  const ask = {
    agent: "ask", version: "1.0.0", title: "Researcher", standing: "usable", fit: 1, evidence: evidence(), gaps: [],
    covered: [{ need: needs[0], by: "R1", pass_rate: 1 }, { need: needs[1], by: "R2 and R3", pass_rate: 0.9 }],
  };
  const exact = { outcome: "exact", needs, picked: { agent: "ask", version: "1.0.0" }, matches: [ask], offer: "ask 1.0.0 already does this" };
  const purposeGap = { need: needs[0], why: "only its purpose says it: no requirement, so no eval case, proves it" };
  const purposeOnly = {
    outcome: "ambiguous", needs: [needs[0]], matches: [{ ...ask, fit: 0.5, covered: [], gaps: [purposeGap] }],
  };
  const partly = { ...ask, fit: 2 / 3, gaps: [{ need: "full access", why: "it asks for read-only access, less than full access" }] };
  const signoff = {
    agent: "sum", version: "2.0.0", title: "Summarizer", standing: "needs-approval", publisher: "alice", fit: 1 / 3,
    covered: [{ need: needs[0], by: "R1" }], gaps: [{ need: needs[1], why: "none of its requirements or its purpose says it" }],
    evidence: evidence({ evaluation: "ev-a", signer: "alice", here: false }), notes: ["it waits for the owner's sign-off here"],
  };
  const unproven = {
    agent: "cite", version: "0.3.0", title: "Citer", standing: "needs-evaluation", publisher: "bob", fit: 0.5,
    covered: [{ need: needs[1], by: "R1", pass_rate: 1 }], gaps: [purposeGap, ...partly.gaps],
    evidence: evidence({ evaluation: "ev-b", signer: "bob", here: false, adversarial: { passed: 0, total: 0 }, model: undefined, finished: undefined }),
    notes: ["evaluate it here before it is used (proofkin factory evaluate cite), or accept bob's report on purpose"],
  };
  const ambiguous = {
    outcome: "ambiguous", needs: [...needs, "full access"], matches: [partly, signoff, unproven],
    passed_over: [{ agent: "old", version: "0.9.0", why: "old is retired" }], offer: "3 agents may fit",
  };
  const missing = { outcome: "missing", needs: ["Triage support tickets by urgency"], matches: [], passed_over: [] };
  const agents = [agentWith({ name: "ask" }), agentWith({ name: "sum", state: "imported" }), agentWith({ name: "cite", state: "imported" })];
  const opened = (name) => ({
    [`GET /api/factory/agents/${name}`]: agents.find((a) => a.name === name) ?? agentWith({ name, state: "draft", active_version: null, releases: [] }),
    [`GET /api/factory/drafts/${name}`]: { problems: [], blueprint: { name, deploy: { folders: [] } } },
  });
  const templates = { templates: [{ name: "researcher", title: "Researcher", purpose: "Finds sources", access: "read-only", eval_cases: 3 }] };
  routes = { "GET /api/factory/agents": { agents }, "GET /api/factory/templates": templates, ...opened("ask"), ...opened("sum"), ...opened("cite") };
  await F.loadFactory();
  const pick = (value) => {
    for (const r of $("#factory-templates").querySelectorAll("input")) r.checked = r.value === value;
  };

  // ---------- Find an agent ----------
  const find = $("#factory-find-dialog");
  const findBox = $("#factory-find-matches");
  const findOffer = $("#factory-find-offer");
  const goal = $("#factory-find-goal");
  const needsField = $("#factory-find-needs");
  await fire($("#factory-find-btn"), "click");
  assert.ok(find.open);
  assert.strictEqual(document.activeElement, goal);
  assert.strictEqual(findOffer.getAttribute("role"), "status");
  assert.ok(findBox.hidden);

  // Nothing asked: it says so under the form and sends nothing.
  calls.length = 0;
  await fire($("#factory-find-form"), "submit");
  assert.strictEqual($("#factory-find-error").textContent, "Say what the agent should do, or what it must have.");
  assert.strictEqual(goal.getAttribute("aria-invalid"), "true");
  assert.deepStrictEqual(posts(), []);

  // Exact: the one to reuse, its release, fit, what covers each need and the evaluation behind it.
  goal.value = `${needs[0]}. ${needs[1]}.`;
  needsField.value = " access:full,  mcp:pdf/read_pdf ,";
  routes["POST /api/factory/matches"] = exact;
  await fire($("#factory-find-form"), "submit");
  assert.deepStrictEqual(posts().map((c) => [c.path, c.body]), [["/api/factory/matches", { goal: goal.value, needs: ["access:full", "mcp:pdf/read_pdf"] }]]);
  assert.strictEqual($("#factory-find-error").textContent, "");
  assert.strictEqual(goal.getAttribute("aria-invalid"), null);
  assert.strictEqual(findOffer.textContent,
    "ask 1.0.0 already does this: it is evaluated and authorized here, and plans use it as agent=ask@1.0.0. Reuse it, or make a new agent.");
  assert.ok(!findBox.hidden);
  assert.deepStrictEqual(items(findBox).map((n) => n.dataset.match), ["ask@1.0.0"]);
  const exactItem = itemOf(findBox, "ask@1.0.0");
  assert.strictEqual(exactItem.querySelector(".badge").textContent, "Usable here");
  assert.ok(exactItem.querySelector(".badge").matches(".ok"));
  assert.match(words(exactItem), /ResearcherFits 100% of the goal: it covers 2 of 2 needs\./);
  assert.deepStrictEqual(lines(exactItem), [
    "Covers: Answer the question first — R1, 100% of their runs passed",
    "Covers: Cite the file and line behind every claim — R2 and R3, 90% of their runs passed",
  ]);
  assert.strictEqual(exactItem.querySelector(".muted.small").textContent,
    "Evaluation ev-7 · 2026-11-24T09:30:00.000Z · run by your agent · 95% of its runs passed on 4 cases · 3 of 3 built-in attacks resisted · on copilot claude-opus-5.5 (max reasoning)");
  assert.strictEqual(buttonOf(exactItem).textContent, "Open ask");
  assert.strictEqual(findBox.querySelector("details"), null, "nothing was passed over");
  assert.strictEqual($("#factory-find-new").textContent, "New agent from this goal");
  assert.ok(!$("#factory-find-new").matches(".primary"), "Find agents stays the one primary button");

  // Purpose alone earns ranking credit, but doesn't cover a need in either dialog.
  goal.value = needs[0];
  needsField.value = "";
  routes["POST /api/factory/matches"] = purposeOnly;
  await fire($("#factory-find-form"), "submit");
  assert.match(words(findBox), /Fits 0% of the goal: it covers 0 of 1 need\./);
  assert.ok(words(findBox).includes(purposeGap.why));

  // Ambiguous: the candidates, best first, each with how it stands here (usable, or an import
  // that needs a sign-off or an evaluation here), its gaps and what stands before its use; and
  // what was passed over, with why.
  routes["POST /api/factory/matches"] = ambiguous;
  await fire($("#factory-find-form"), "submit");
  assert.strictEqual(findOffer.textContent,
    "3 agents may fit, but none both covers every need and is ready to use here: choose one to reuse, or make a new agent. 1 agent that would fit isn't offered: see why below.");
  assert.deepStrictEqual(items(findBox).map((n) => n.dataset.match), ["ask@1.0.0", "sum@2.0.0", "cite@0.3.0"]);
  const badges = (key) => itemOf(findBox, key).querySelectorAll(".badge").map((b) => [b.textContent, b.className]);
  assert.deepStrictEqual(badges("ask@1.0.0"), [["Usable here", "badge ok"]]);
  assert.deepStrictEqual(badges("sum@2.0.0"), [["Needs your sign-off", "badge busy"], ["From alice", "badge neutral"]]);
  assert.deepStrictEqual(badges("cite@0.3.0"), [["Needs an evaluation here", "badge busy"], ["From bob", "badge neutral"]]);
  assert.match(words(itemOf(findBox, "ask@1.0.0")), /Fits 67% of the goal: it covers 2 of 3 needs\./);
  assert.match(words(itemOf(findBox, "cite@0.3.0")), /Fits 33% of the goal: it covers 1 of 3 needs\./);
  assert.ok(lines(itemOf(findBox, "ask@1.0.0")).includes("Lacks: full access — it asks for read-only access, less than full access"));
  assert.deepStrictEqual(lines(itemOf(findBox, "sum@2.0.0")), [
    "Covers: Answer the question first — R1",
    "Lacks: Cite the file and line behind every claim — none of its requirements or its purpose says it",
  ]);
  assert.match(words(itemOf(findBox, "sum@2.0.0")), /signed by alice, not run here/);
  assert.match(words(itemOf(findBox, "sum@2.0.0")), /Before it is used: it waits for the owner's sign-off here\./);
  assert.strictEqual(itemOf(findBox, "cite@0.3.0").querySelector(".muted.small").textContent,
    "Evaluation ev-b · signed by bob, not run here · 95% of its runs passed on 4 cases · no built-in attacks run");
  assert.deepStrictEqual(items(findBox).map((n) => buttonOf(n).textContent), ["Open ask", "Open sum to sign it off", "Open cite to evaluate it"]);
  const passed = findBox.querySelector("details.factory-passed");
  assert.strictEqual(passed.querySelector("summary").textContent, "Not offered (1): retired, not verified or not authorized here");
  assert.deepStrictEqual(lines(passed), ["old 0.9.0: old is retired"]);

  // Opening a candidate opens it where its next step is; closing it goes back to Find an agent.
  await fire(buttonOf(itemOf(findBox, "sum@2.0.0")), "click");
  assert.ok(!find.open);
  assert.ok($("#factory-agent-dialog").open);
  assert.strictEqual(F.factoryState.open, "sum");
  assert.strictEqual(F.factoryState.tab, "releases");
  $("#factory-agent-dialog").close();
  assert.strictEqual(document.activeElement, $("#factory-find-btn"));
  await fire($("#factory-find-btn"), "click");
  assert.ok(findBox.hidden, "it opens again without the last answer");
  assert.strictEqual(findOffer.textContent, "");
  await fire($("#factory-find-form"), "submit");
  await fire(buttonOf(itemOf(findBox, "cite@0.3.0")), "click");
  assert.strictEqual(F.factoryState.open, "cite");
  assert.strictEqual(F.factoryState.tab, "evaluate");
  $("#factory-agent-dialog").close();

  // Missing: it says no agent fits, and New agent from this goal starts one with its words
  // and what it must have.
  await fire($("#factory-find-btn"), "click");
  goal.value = "Triage support tickets by urgency";
  needsField.value = "access:full, mcp:pdf";
  routes["POST /api/factory/matches"] = missing;
  await fire($("#factory-find-form"), "submit");
  assert.strictEqual(findOffer.textContent, "No agent here fits this goal: make a new agent for it.");
  assert.deepStrictEqual(items(findBox), []);
  assert.deepStrictEqual(findBox.querySelectorAll("button").map((b) => b.textContent), ["New agent from this goal"]);
  await fire($("#factory-find-new"), "click");
  assert.ok(!find.open);
  assert.ok($("#factory-new-dialog").open);
  assert.strictEqual($("#factory-description").value, "Triage support tickets by urgency");
  assert.strictEqual($("#factory-new-needs").value, "access:full, mcp:pdf");
  assert.strictEqual(document.activeElement, $("#factory-name"));
  $("#factory-name").value = "triage-full";
  pick("");
  routes["POST /api/factory/drafts"] = exact;
  calls.length = 0;
  await fire($("#factory-new-form"), "submit");
  assert.deepStrictEqual(posts().map((c) => c.body),
    [{ name: "triage-full", description: "Triage support tickets by urgency", needs: ["access:full", "mcp:pdf"] }]);
  // What it must have goes to the model that writes the draft: not without words.
  $("#factory-description").value = "";
  pick("researcher");
  calls.length = 0;
  await fire($("#factory-new-form"), "submit");
  assert.deepStrictEqual(posts(), []);
  assert.strictEqual($("#factory-new-error").textContent, "Say what the agent should do: your model's draft asks for what it must have.");
  assert.strictEqual(document.activeElement, $("#factory-description"));
  $("#factory-new-dialog").close();
  $("#factory-new-needs").value = "";
  needsField.value = "";

  // Refused: in the server's words, at the field it names, with no stale answer.
  await fire($("#factory-find-btn"), "click");
  routes["POST /api/factory/matches"] = exact;
  await fire($("#factory-find-form"), "submit");
  needsField.value = "access:root";
  routes["POST /api/factory/matches"] = new Error('"access:root": access is read-only, workspace-write or full');
  await fire($("#factory-find-form"), "submit");
  assert.strictEqual($("#factory-find-error").textContent, '"access:root": access is read-only, workspace-write or full');
  assert.strictEqual(document.activeElement, needsField);
  assert.strictEqual(needsField.getAttribute("aria-invalid"), "true");
  assert.ok(findBox.hidden);
  assert.strictEqual(findOffer.textContent, "");
  assert.strictEqual($("#factory-find-submit").textContent, "Find agents");
  await fire($("#factory-find-cancel"), "click");

  // ---------- New agent: reuse first, a variant on purpose ----------
  const dialog = $("#factory-new-dialog");
  const newBox = $("#factory-new-matches");
  const submit = $("#factory-new-submit");
  await fire($("#factory-new-btn"), "click");
  $("#factory-name").value = "ask2";
  pick("researcher");
  $("#factory-description").value = "Answer with sources";
  calls.length = 0;
  routes["POST /api/factory/drafts"] = exact;
  await fire($("#factory-new-form"), "submit");
  // An agent fits: nothing is drafted, the dialog stays with the offer, and Create draft
  // becomes Create as a variant.
  assert.deepStrictEqual(posts().map((c) => c.body), [{ name: "ask2", template: "researcher", description: "Answer with sources" }]);
  assert.ok(dialog.open);
  assert.strictEqual($("#factory-new-error").textContent, "", "an offer isn't an error");
  assert.strictEqual($("#factory-new-offer").getAttribute("role"), "status");
  assert.strictEqual($("#factory-new-offer").textContent,
    "ask 1.0.0 already does this: it is evaluated and authorized here, and plans use it as agent=ask@1.0.0. Reuse it, or create your draft anyway, as a variant on purpose.");
  assert.deepStrictEqual(items(newBox).map((n) => n.dataset.match), ["ask@1.0.0"]);
  assert.strictEqual(submit.textContent, "Create as a variant");
  assert.strictEqual(document.activeElement, submit);
  assert.deepStrictEqual(dialog.querySelectorAll(".primary"), [submit], "one primary button");

  // Another name keeps the offer; the variant is drafted on purpose.
  $("#factory-name").value = "ask-strict";
  await fire($("#factory-name"), "input");
  assert.strictEqual(submit.textContent, "Create as a variant");
  const advance = factoryClock();
  const toasts = [];
  sandbox.toast = (text) => toasts.push(text);
  const path = "/api/factory/drafts";
  const limit = sandbox.requestLimit(path);
  assert.ok(limit > 0);
  let signal;
  // Use the page's real api and limitedFetch, with only the HTTP answers stubbed.
  sandbox.api = loadApp({
    signIn: Promise.resolve(), token: "test", authLost: false,
    setTimeout: sandbox.setTimeout, clearTimeout: sandbox.clearTimeout,
    fetch: async (url, options) => {
      const answer = await api(url, options);
      if (url === path) signal = options.signal;
      return { status: url === path && !answer.outcome ? 202 : 200, ok: true, json: async () => answer };
    },
  }).api;
  const pending = { name: "ask-strict", state: "drafting" };
  routes[`POST ${path}`] = pending;
  agents.push({ ...pending, has_draft: false });
  calls.length = 0;
  await fire($("#factory-new-form"), "submit");
  assert.deepStrictEqual(posts().map((c) => c.body), [{ name: "ask-strict", template: "researcher", description: "Answer with sources", variant: true }]);
  assert.ok(!dialog.open);
  assert.ok(newBox.hidden);
  assert.strictEqual($("#factory-new-offer").textContent, "");
  assert.strictEqual(submit.textContent, "Create draft");
  assert.ok(!sandbox.buttonBusy(submit));
  assert.ok(!$("#factory-agent-dialog").open);
  await advance(limit + 1);
  assert.strictEqual(signal.aborted, false);
  const row = () => $('#factory-list [data-agent="ask-strict"]');
  assert.match(row().textContent, /Drafting.*model is still working/);
  assert.ok(!row().querySelector("button"), "no blueprint to open until it is ready");
  assert.ok(!calls.some((c) => c.path.endsWith("/ask-strict")));
  assert.ok(!toasts.some((s) => /connection|other tabs/i.test(s)));
  agents.pop();
  Object.assign(routes, opened("ask-strict"));
  agents.push(routes["GET /api/factory/agents/ask-strict"]);
  sandbox.applyEvent({ type: "factory", agent: "ask-strict", draft: "ask-strict", state: "ready" });
  await advance(250);
  assert.match(row().textContent, /Draft/);
  await fire(row().querySelector("button"), "click");
  assert.strictEqual(F.factoryState.draft.blueprint.name, "ask-strict");
  $("#factory-agent-dialog").close();

  // Ambiguous: the candidates to choose from; other words ask again, with no variant.
  await fire($("#factory-new-btn"), "click");
  assert.ok(newBox.hidden, "it opens without the last offer");
  $("#factory-name").value = "ask-fr";
  pick("researcher");
  $("#factory-description").value = "Answer in French";
  routes["POST /api/factory/drafts"] = ambiguous;
  await fire($("#factory-new-form"), "submit");
  assert.strictEqual($("#factory-new-offer").textContent,
    "3 agents may fit, but none both covers every need and is ready to use here: choose one to reuse, or create your draft anyway, as a variant on purpose. 1 agent that would fit isn't offered: see why below.");
  assert.deepStrictEqual(items(newBox).map((n) => n.dataset.match), ["ask@1.0.0", "sum@2.0.0", "cite@0.3.0"]);
  assert.ok(newBox.querySelector("details.factory-passed"));
  $("#factory-description").value = "Answer in French, with sources";
  await fire($("#factory-description"), "input");
  assert.ok(newBox.hidden);
  assert.strictEqual($("#factory-new-offer").textContent, "");
  assert.strictEqual(submit.textContent, "Create draft");
  routes["POST /api/factory/drafts"] = purposeOnly;
  calls.length = 0;
  await fire($("#factory-new-form"), "submit");
  assert.deepStrictEqual(posts().map((c) => c.body), [{ name: "ask-fr", template: "researcher", description: "Answer in French, with sources" }]);
  assert.match(words(newBox), /Fits 0% of the goal: it covers 0 of 1 need\./);

  // Reusing a candidate closes New agent and opens it.
  await fire(buttonOf(itemOf(newBox, "ask@1.0.0")), "click");
  assert.ok(!dialog.open);
  assert.strictEqual(F.factoryState.open, "ask");
  assert.strictEqual(F.factoryState.tab, "overview");
  $("#factory-agent-dialog").close();
  assert.strictEqual(document.activeElement, $("#factory-new-btn"));

  // Missing: nothing fits. A failure arrives after the form closed, and survives a reload.
  await fire($("#factory-new-btn"), "click");
  $("#factory-name").value = "triage";
  pick("researcher");
  $("#factory-description").value = "";
  routes[`POST ${path}`] = { name: "triage", state: "drafting" };
  agents.push({ ...routes[`POST ${path}`], has_draft: false });
  calls.length = 0;
  await fire($("#factory-new-form"), "submit");
  assert.deepStrictEqual(posts().map((c) => c.body), [{ name: "triage", template: "researcher" }]);
  assert.ok(!dialog.open);
  await advance(0);
  const reason = "the model stopped before writing the blueprint";
  agents.pop();
  agents.push({ name: "triage", state: "failed", reason, has_draft: false });
  sandbox.applyEvent({ type: "factory", agent: "triage", draft: "triage", state: "failed", reason });
  assert.ok(toasts.at(-1).includes(reason));
  await advance(250);
  const failure = () => $('#factory-list [data-agent="triage"]');
  assert.ok(failure().textContent.includes(reason));
  assert.deepStrictEqual(failure().querySelectorAll("button").map((b) => b.textContent), ["Dismiss"], "no blueprint to open");
  $("#factory-list").replaceChildren();
  await F.loadFactory();
  assert.ok(failure().textContent.includes(reason));

  console.log("ok: Find an agent and New agent show the agents that fit a goal with their release, fit, evidence and gaps, tell usable releases from imports that need a sign-off or an evaluation, and a variant stays possible");
}

// What /releases/{version}/work answers (src/factory/work.rs), for release `version`.
const count = (value, refs = []) => ({ value, refs });
const taskRef = (run, step) => ({ ref: "task", run, step });
const workMetrics = (version, more = {}) => {
  const outcomes = Object.fromEntries(["passed", "failed", "timed_out", "lost_contact", "needs_you", "cancelling", "paused",
    "running", "waiting", "cancelled", "skipped"].map((k) => [k, count(0)]));
  const evalCounts = () => ({ runs: count(0), passed: count(0), failed: count(0), unfinished: count(0) });
  return {
    release: { agent: NAME, version }, window: { start_unix_ms: 0, end_unix_ms: 1 }, activity: "used", scanned: [{ ref: "run", run: "r1" }],
    tasks: count(3, [taskRef("r1", "a"), taskRef("r1", "b"), taskRef("r2", "a")]),
    purposes: { production: count(2, [taskRef("r1", "a"), taskRef("r2", "a")]), automatic_retry: count(1, [taskRef("r1", "b")]), manual_retry: count(0) },
    outcomes: { ...outcomes, passed: count(1, [taskRef("r1", "a")]), timed_out: count(1, [taskRef("r1", "b")]), lost_contact: count(null, [taskRef("r2", "a")]) },
    kinds: [[{ skill: "review" }, count(3, [taskRef("r1", "a")])]],
    plans: count(1, [{ ref: "plan", plan: "nightly" }]), runs: count(2, [{ ref: "run", run: "r1" }, { ref: "run", run: "r2" }]), repeated_use: null,
    interventions: Object.fromEntries(["sign_offs", "changes_asked", "manual_retries", "cancellations", "pauses", "takeovers"].map((k) => [k, count(0)])),
    checks: Object.fromEntries(["passed", "failed", "fails_anyway", "timed_out", "stopped"].map((k) => [k, count(0)])),
    durations: { total_ms: null, median_ms: 60000, refs: [taskRef("r1", "a")] },
    usage: { recorded: {}, reported: count(0), unreported: count(3) },
    evaluations: { evaluation: evalCounts(), canary: evalCounts(), drift: evalCounts() },
    time_saved: { total_ms: null, tasks: [
      { task: taskRef("r1", "a"), baseline: { scope: "release", baseline: { source: "entered", duration_ms: 1800000, by: "me", at: "2026-03-02T10:00:00Z" } }, saved_ms: 1200000 },
      { task: taskRef("r2", "a"), kind: { skill: "review" }, baseline: null },
    ] },
    task_list: [], gaps: [{ kind: "ledger", id: "r2", why: "it isn't there" }],
    baselines: { baseline: { source: "entered", duration_ms: 1800000, by: "me", at: "2026-03-02T10:00:00Z" }, skills: {} },
    ...more,
  };
};

async function workCases() {
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  const opened = [];
  sandbox.openRun = (id) => opened.push(["run", id]);
  sandbox.openPlanGraph = (id) => opened.push(["plan", id]);
  let confirmed = null;
  sandbox.confirmDialog = async (asked) => {
    confirmed = asked;
    return true;
  };
  const agent = agentWith({ releases: [release("1.0.0", []), release("0.9.0", []),
    release("1.1.0", [], { state: "pending-approval", pending: [{ approver: "me" }] })] });
  const W = `${AGENT}/releases`;
  open(agent, undefined, {
    [`GET ${W}/1.0.0/work?since=7d`]: workMetrics("1.0.0"),
    [`GET ${W}/1.0.0/work?since=30d`]: workMetrics("1.0.0", { activity: "unused", tasks: count(0), kinds: [], baselines: { baseline: null, skills: {} },
      time_saved: { total_ms: null, tasks: [] }, gaps: [] }),
    [`GET ${W}/0.9.0/work?since=30d`]: workMetrics("0.9.0", { tasks: count(null, [taskRef("r1", "a")]), baselines: null,
      time_saved: { total_ms: null, tasks: [{ task: taskRef("r1", "a"), kind: { skill: "review" }, baseline: null, saved_ms: null }] },
      gaps: [{ kind: "baselines", id: NAME, why: "baselines.json is damaged" }] }),
  });
  const gets = () => calls.filter((c) => c.method === "GET").map((c) => c.path);
  const rowsOf = (caption) => $(`[aria-label="${caption}"]`).querySelectorAll("tr")
    .map((tr) => [tr.querySelector("th").textContent, tr.querySelector("td").textContent]);

  // Releases shows the active release's last 7 days, picked among its released ones only.
  F.factoryState.tab = "releases";
  F.renderFactoryReleases();
  await settle();
  assert.deepStrictEqual(gets(), [`${W}/1.0.0/work?since=7d`]);
  const version = $("#factory-work-version");
  assert.deepStrictEqual(version.querySelectorAll("option").map((o) => [o.value, o.textContent]), [["1.0.0", "1.0.0 (active)"], ["0.9.0", "0.9.0"]]);
  assert.strictEqual(version.value, "1.0.0");
  assert.strictEqual($("#factory-work-window").value, "7");
  assert.strictEqual($("#factory-work-activity").textContent, `${NAME}@1.0.0 had 3 tasks in this time.`);

  // Production work apart from retries; what can't be told reads unknown.
  const work = Object.fromEntries(rowsOf("Production work"));
  assert.strictEqual(work.Tasks, "3");
  assert.strictEqual(work["First tries"], "2");
  assert.strictEqual(work["Run again by the boss"], "1");
  assert.strictEqual(work["Used by more than one plan"], "unknown");
  assert.strictEqual(work["Time, in all"], "unknown");
  assert.strictEqual(work["Time, the median task"], "1 min");
  assert.strictEqual(work["Usage its tasks reported"], "unknown");
  // Timed out and Lost contact are rows of their own, never Failed; a 0 nobody needs is left out.
  assert.deepStrictEqual(rowsOf("How its tasks ended"), [["Passed", "1"], ["Failed", "0"], ["Timed out", "1"], ["Lost contact", "unknown (1 found)"]]);
  assert.deepStrictEqual(rowsOf("Kinds of work"), [["Skill review", "3"]]);
  assert.ok($('[aria-label="Evaluations, canaries and drift watches"]'), "evaluations are counted apart from its tasks");
  assert.match($("#factory-work-gaps").textContent, /The ledger of run r2: it isn't there/);

  // A count opens the records it counts, and each record opens what it names.
  const evidence = $("#factory-work-evidence");
  assert.ok(evidence.hidden);
  const plans = $('[aria-label="Production work"]').querySelectorAll("button").find((b) => b.textContent === "1" && /plans/.test(b.getAttribute("aria-label")));
  assert.strictEqual(plans.getAttribute("aria-label"), "1: show the plans");
  await fire(plans, "click");
  assert.ok(!evidence.hidden);
  assert.strictEqual(document.activeElement, $("#factory-work-evidence-h"));
  assert.strictEqual($("#factory-work-evidence-h").textContent, "Plans: 1 record");
  await fire(evidence.querySelector("button"), "click");
  const lost = $('[aria-label="How its tasks ended"]').querySelectorAll("button").find((b) => b.textContent === "unknown (1 found)");
  await fire(lost, "click");
  assert.deepStrictEqual(evidence.querySelectorAll("li button").map((b) => b.textContent), ["Step a of run r2"]);
  await fire(evidence.querySelector("li button"), "click");
  assert.deepStrictEqual(opened, [["plan", "nightly"], ["run", "r2"]]);

  // Time saved names the baseline it is measured against, and is unknown without one.
  const saved = $(".factory-work-saved").querySelectorAll("li").map((li) => li.textContent);
  assert.strictEqual(saved[0], "1 task against the release's baseline, 30 min without the agent (entered), set by you 2026-03-02T10:00:00.000Z: 20 min saved.");
  assert.strictEqual(saved[1], "1 task with no baseline: their time saved is unknown. Set the release's baseline, or their skill's, below.");
  assert.strictEqual($("#factory-work-saved-total").textContent, "In all: unknown, as a task above has no baseline or no recorded time.");

  // Coming back to Releases asks for its work again; drawing Releases again doesn't. Tokens
  // a task didn't report read unknown, never 0, and a long list of records shows a page at a time.
  const runRefs = Array.from({ length: 120 }, (_, i) => ({ ref: "run", run: `r${i}` }));
  routes[`GET ${W}/1.0.0/work?since=7d`] = workMetrics("1.0.0", { runs: count(120, runRefs),
    usage: { recorded: { input_tokens: 900 }, reported: count(1, [taskRef("r1", "a")]), unreported: count(2) } });
  const before = gets().length;
  F.selectFactoryTab("overview");
  F.selectFactoryTab("releases");
  await settle();
  assert.deepStrictEqual(gets().slice(before), [`${W}/1.0.0/work?since=7d`]);
  F.selectFactoryTab("releases");
  F.renderFactoryReleases();
  await settle();
  assert.strictEqual(gets().length, before + 1);
  assert.strictEqual(Object.fromEntries(rowsOf("Production work"))["Usage its tasks reported"], "900 in, unknown out tokens");
  const runsCount = $('[aria-label="Production work"]').querySelectorAll("button").find((b) => b.textContent === "120");
  await fire(runsCount, "click");
  const listed = () => $("#factory-work-evidence").querySelectorAll("li button").length;
  assert.strictEqual(listed(), 50);
  const more = $("#factory-work-evidence").querySelectorAll("button").find((b) => /more of/.test(b.textContent));
  assert.strictEqual(more.textContent, "Show 50 more of 70");
  await fire(more, "click");
  assert.strictEqual(listed(), 100);
  assert.strictEqual(document.activeElement.textContent, "Run r50");
  assert.strictEqual(more.textContent, "Show 20 more of 20");
  await fire(more, "click");
  assert.strictEqual(listed(), 120);
  assert.ok(more.hidden);

  // Another window, then another release: each asks for its own. With no passed task, time
  // saved is nothing only against a baseline; with none set it is unknown, never zero.
  const range = $("#factory-work-window");
  routes[`GET ${W}/1.0.0/work?since=90d`] = workMetrics("1.0.0", { activity: "unused", tasks: count(0), kinds: [],
    time_saved: { total_ms: 0, tasks: [] }, gaps: [] });
  range.value = "90";
  await fire(range, "change");
  assert.strictEqual($("#factory-work-saved-total").textContent, "No task passed in this time, so it saved no time to count.");
  range.value = "30";
  await fire(range, "change");
  assert.strictEqual(gets().at(-1), `${W}/1.0.0/work?since=30d`);
  assert.match($("#factory-work-activity").textContent, /wasn't used in this time: no task in 1 run acted as it/);
  assert.strictEqual($("#factory-work-saved-total").textContent,
    "Unknown: no task passed, and the release has no baseline to measure against. Set one below.");
  assert.strictEqual($("#factory-base-list").textContent, "None set: its time saved reads unknown.");
  version.value = "0.9.0";
  await fire(version, "change");
  assert.strictEqual(gets().at(-1), `${W}/0.9.0/work?since=30d`);
  // Tasks found while records are missing are "at least", and baselines that can't be read
  // aren't "none set": both leave the time saved unknown, saying why.
  assert.strictEqual($("#factory-work-activity").textContent,
    `${NAME}@0.9.0 had at least 1 task in this time; records that may hold more couldn't be read (below).`);
  assert.strictEqual($(".factory-work-saved").querySelector("li").textContent,
    "1 task whose time saved is unknown: the release's baselines couldn't be read (below).");
  assert.strictEqual($("#factory-work-saved-total").textContent, "In all: unknown, as its baselines couldn't be read.");
  assert.strictEqual($("#factory-base-list").textContent, "They couldn't be read (below): its time saved reads unknown.");
  // Between two dates: refused before it asks while they can't be a window; the last day counts.
  version.value = "1.0.0";
  F.factoryState.work.version = "1.0.0";
  range.value = "custom";
  const asked = calls.length;
  await fire(range, "change");
  assert.ok(!$("#factory-work-custom").hidden);
  assert.strictEqual($("#factory-work-range-error").textContent, "Choose the first and the last day.");
  const from = $("#factory-work-from");
  const to = $("#factory-work-to");
  from.value = "2026-03-05";
  await fire(from, "change");
  to.value = "2026-03-02";
  await fire(to, "change");
  assert.strictEqual($("#factory-work-range-error").textContent, "The first day comes after the last.");
  assert.strictEqual(calls.length, asked);
  // The last day ends at the next local midnight, which a change of clocks moves off 24 hours.
  const start = Date.parse("2026-03-02T00:00:00");
  const end = new Date(2026, 2, 6).getTime();
  const query = `?from=${encodeURIComponent(new Date(start).toISOString())}&to=${encodeURIComponent(new Date(end).toISOString())}`;
  routes[`GET ${W}/1.0.0/work${query}`] = workMetrics("1.0.0");
  from.value = "2026-03-02";
  await fire(from, "change");
  to.value = "2026-03-05";
  await fire(to, "change");
  assert.strictEqual($("#factory-work-range-error").textContent, "");
  assert.strictEqual(gets().at(-1), `${W}/1.0.0/work${query}`);

  // An entered baseline: refused before it sends without minutes; the server's refusal shows
  // in its words, keeping what was typed; then it saves, for a skill.
  const save = $("#factory-base-save");
  const minutes = $("#factory-base-minutes");
  await fire($("#factory-base-form"), "submit");
  assert.strictEqual($("#factory-base-error").textContent, "Enter how many minutes it takes without the agent, more than 0.");
  assert.strictEqual(document.activeElement, minutes);
  assert.strictEqual(minutes.getAttribute("aria-invalid"), "true");
  $("#factory-base-skill").value = "review";
  minutes.value = "30";
  routes[`PUT ${W}/1.0.0/baselines`] = new Error("ux-triage@1.0.0 has no skill review");
  await fire($("#factory-base-form"), "submit");
  assert.deepStrictEqual(calls.at(-1), { method: "PUT", path: `${W}/1.0.0/baselines`, body: { skill: "review", duration_ms: 1800000 } });
  assert.strictEqual($("#factory-base-error").textContent, "ux-triage@1.0.0 has no skill review");
  assert.strictEqual(minutes.value, "30");
  assert.strictEqual(save.textContent, "Save baseline");
  assert.ok(!save.hasAttribute("aria-disabled"));
  assert.strictEqual(document.activeElement, save);
  let busy = null;
  const savedAnswer = { baseline: null, skills: { review: { source: "entered", duration_ms: 1800000, by: "me", at: "2026-03-02T10:00:00Z" } } };
  Object.defineProperty(routes, `PUT ${W}/1.0.0/baselines`, { configurable: true, enumerable: true, get() {
    busy = [save.textContent, save.getAttribute("aria-disabled")];
    return savedAnswer;
  } });
  await fire($("#factory-base-form"), "submit");
  assert.deepStrictEqual(busy, ["Saving…", "true"]);
  assert.deepStrictEqual(calls.at(-2).body, { skill: "review", duration_ms: 1800000 });
  assert.strictEqual(calls.at(-1).path, `${W}/1.0.0/work${query}`, "it shows the work again with the baseline set");
  assert.strictEqual(document.activeElement, $("#factory-base-h"));

  // A measured baseline: the median of finished steps done without the agent that the owner picks.
  routes[`GET ${AGENT}/comparable?skill=review`] = { tasks: [
    { run: "h1", step: "a", skill: "review", duration_ms: 600000, ended_unix_ms: 1 },
    { run: "h2", step: "b", skill: "review", duration_ms: 1200000, ended_unix_ms: 2 },
    { run: "h3", step: "c", skill: "review", duration_ms: 3600000, ended_unix_ms: 3 },
  ], median_ms: 1200000, omitted: 0, gaps: [{ kind: "ledger", id: "h9", why: "it isn't there" }] };
  $("#factory-base-skill").value = "review";
  const [entered, measured] = $("#factory-base-form").querySelectorAll('input[name="factory-base-how"]');
  entered.checked = false;
  measured.checked = true;
  await fire(measured, "change");
  assert.strictEqual(gets().at(-1), `${AGENT}/comparable?skill=review`);
  assert.ok($("#factory-base-minutes").closest(".field").hidden);
  assert.match($("#factory-base-pick").textContent, /Runs that couldn't be read: h9/);
  await fire($("#factory-base-form"), "submit");
  assert.strictEqual($("#factory-base-error").textContent, "Choose at least one task done without the agent.");
  const boxes = $("#factory-base-pick").querySelectorAll("input[type=checkbox]");
  boxes[0].checked = true;
  await fire(boxes[0], "change");
  boxes[1].checked = true;
  await fire(boxes[1], "change");
  assert.strictEqual($("#factory-base-median").textContent, "The median of 2 tasks chosen: 15 min");
  await fire($("#factory-base-pick").querySelectorAll("button")[2], "click");
  assert.deepStrictEqual(opened.at(-1), ["run", "h3"]);
  await fire($("#factory-base-form"), "submit");
  assert.deepStrictEqual(calls.filter((c) => c.method === "PUT").at(-1).body, { skill: "review", tasks: [{ run: "h1", step: "a" }, { run: "h2", step: "b" }] });

  // Clearing one asks first, then clears that one.
  const clear = $("#factory-base-list").querySelector("button");
  assert.strictEqual(clear.getAttribute("aria-label"), "Clear the release's baseline");
  routes[`DELETE ${W}/1.0.0/baselines`] = {};
  await fire(clear, "click");
  assert.strictEqual(confirmed.title, "Clear the release's baseline?");
  assert.deepStrictEqual(calls.filter((c) => c.method === "DELETE").map((c) => c.path), [`${W}/1.0.0/baselines`]);

  // An agent with no release says what will show here, and asks for nothing.
  calls.length = 0;
  open(agentWith({ releases: [release("1.1.0", [], { state: "pending-approval" })] }));
  F.factoryState.work = null;
  F.renderFactoryReleases();
  await settle();
  assert.deepStrictEqual(gets(), []);
  assert.match($("#fpanel-releases .factory-work").textContent, /Once it has a release, the work it does as that release is counted here/);

  console.log("ok: a release's work by window, with unknowns, its evidence, time saved by baseline, and baselines entered, measured and cleared");
}

async function deleteCases() {
  const toasts = [];
  sandbox.toast = (text, kind) => toasts.push(kind ? `${kind}: ${text}` : text);
  let asked = null;
  let answer = false;
  sandbox.confirmDialog = async (question) => {
    asked = question;
    return answer;
  };
  const settle = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));
  const gone = (text) => Object.assign(new Error(text), { status: 404 });
  const rowOf = (name) => $(`#factory-list [data-agent="${name}"] button`);
  const slotOf = (name) => $(`#factory-list [data-agent-removed="${name}"]`);
  const listed = () => $("#factory-list").children.map((li) => li.dataset.agent
    ?? (li.dataset.agentRemoved ? `(${li.dataset.agentRemoved})` : li.className));
  const dialog = $("#factory-agent-dialog");
  const draft = { problems: [], blueprint: { deploy: { folders: [] } } };
  const never = { state: "draft", active_version: null, releases: [], versions: [], has_draft: true };
  const live = agentWith({ name: "live", versions: ["1.0.0"], has_draft: true });
  const drafty = agentWith({ name: "drafty", ...never });
  const brought = agentWith({ name: "brought", ...never, state: "imported", has_draft: false,
    imported: { publisher: "carol", publisher_id: "peer-c" } });
  const spare = agentWith({ name: "spare", ...never });
  const old = agentWith({ name: "old", state: "retired", versions: ["1.0.0"], has_draft: false });
  const list = (...agents) => {
    routes["GET /api/factory/agents"] = { agents };
  };
  routes = {};
  for (const a of [live, drafty, brought, spare, old]) {
    routes[`GET /api/factory/agents/${a.name}`] = a;
    routes[`GET /api/factory/drafts/${a.name}`] = draft;
  }
  list(live, drafty, brought, spare, old);
  await F.loadFactory();
  assert.deepStrictEqual(listed(), ["live", "drafty", "brought", "spare", "factory-retired"]);
  const openAgent = async (name) => {
    await fire(factoryButton(name), "click");
    assert.ok(dialog.open, `${name}'s dialog opens`);
  };
  const factoryButton = (name) => rowOf(name) ?? $(`#factory-list .factory-retired [data-agent="${name}"] button`);

  // One with a release has no Delete; a draft and an import never released have it.
  await openAgent("live");
  assert.strictEqual($("#factory-delete-btn"), null);
  dialog.close();
  await openAgent("brought");
  assert.strictEqual($("#factory-delete-btn").textContent, "Delete agent");
  assert.match($("#factory-delete-hint").textContent, /^Deletes the imported agent, its builds, evaluations and history now\. .*Undo brings it back for 10 minutes\.$/);
  dialog.close();
  await openAgent("drafty");
  const del = $("#factory-delete-btn");
  assert.ok(del.matches(".btn.danger"));
  assert.strictEqual(del.getAttribute("aria-describedby"), "factory-delete-hint");
  assert.match($("#factory-delete-hint").textContent, /^Deletes its draft, builds, evaluations and history now\./);

  // Refused: the agent's words by Delete, the dialog still open, Delete usable again.
  const refused = "drafty has an evaluation running: cancel it, then delete it";
  routes["DELETE /api/factory/drafts/drafty"] = Object.assign(new Error(refused), { status: 409 });
  calls.length = 0;
  await fire(del, "click");
  assert.deepStrictEqual(calls.filter((c) => c.method === "DELETE").map((c) => c.path), ["/api/factory/drafts/drafty"]);
  assert.strictEqual($("#factory-delete-error").textContent, refused);
  assert.strictEqual($("#factory-delete-error").getAttribute("role"), "alert");
  assert.ok(dialog.open);
  assert.strictEqual(del.textContent, "Delete agent");
  assert.ok(!del.hasAttribute("data-busy"));
  assert.strictEqual(document.activeElement, del);
  assert.deepStrictEqual(toasts, []);

  // Deleted at once, asking nothing: its dialog closes, its row becomes its Undo, in its place,
  // with focus on Undo, and the toast says who deleted it. As a browser does, the dialog fires
  // close as a task of its own: its handler, which moves focus, doesn't take it from Undo.
  routes["DELETE /api/factory/drafts/drafty"] = { name: "drafty", by: "boss", at: "2025-05-02T10:00:00Z", undo_ms: 600_000 };
  dialog.close = function close() {
    this.removeAttribute("open");
    setTimeout(() => this.dispatchEvent(newEvent("close")), 0);
  };
  await fire(del, "click");
  delete dialog.close;
  await settle();
  assert.strictEqual(asked, null, "Delete asks nothing first");
  assert.ok(!dialog.open);
  assert.deepStrictEqual(listed(), ["live", "(drafty)", "brought", "spare", "factory-retired"]);
  assert.strictEqual(slotOf("drafty").querySelector("span").textContent, "Deleted drafty: Undo brings it back for 10 minutes.");
  const undo = slotOf("drafty").querySelector("[data-undo]");
  assert.strictEqual(document.activeElement, undo);
  assert.deepStrictEqual(toasts, ["boss deleted drafty"]);

  // Its factory event redraws the list: the Undo keeps its place and its focus.
  list(live, brought, spare, old);
  F.onFactoryEvent({ type: "factory", agent: "drafty", deleted: true, by: "boss" });
  await settle(300);
  assert.deepStrictEqual(listed(), ["live", "(drafty)", "brought", "spare", "factory-retired"]);
  assert.strictEqual(document.activeElement, slotOf("drafty").querySelector("[data-undo]"));

  // Undo restores it: its row is back where it was, with focus on it.
  routes["POST /api/factory/drafts/drafty/restore"] = { name: "drafty", by: "boss", deleted_by: "boss", deleted_at: "2025-05-02T10:00:00Z" };
  list(live, drafty, brought, spare, old);
  calls.length = 0;
  await fire(slotOf("drafty").querySelector("[data-undo]"), "click");
  await settle();
  assert.deepStrictEqual(posts().map((c) => c.path), ["/api/factory/drafts/drafty/restore"]);
  assert.deepStrictEqual(listed(), ["live", "drafty", "brought", "spare", "factory-retired"]);
  assert.strictEqual(document.activeElement, rowOf("drafty"));

  // Its Undo goes when the agent's trash stops keeping it, at its undo_until (the deletion's
  // time, not the answer's), focus going to New agent.
  await openAgent("brought");
  routes["DELETE /api/factory/drafts/brought"] = { name: "brought", by: "boss", undo_ms: 600_000, undo_until: new Date(Date.now() + 200).toISOString() };
  list(live, drafty, spare, old);
  await fire($("#factory-delete-btn"), "click");
  assert.deepStrictEqual(listed(), ["live", "drafty", "(brought)", "spare", "factory-retired"]);
  await settle(300);
  assert.deepStrictEqual(listed(), ["live", "drafty", "spare", "factory-retired"]);
  assert.strictEqual(document.activeElement, $("#factory-new-btn"));

  // Deleted on another page while its dialog is open here: it leaves the list, and the dialog
  // closes, the card saying why and who, though the agent's watch sends its own event, naming
  // nobody, close behind.
  await openAgent("spare");
  list(live, drafty, old);
  routes["GET /api/factory/agents/spare"] = gone("the factory has no agent 'spare'");
  F.onFactoryEvent({ type: "factory", agent: "spare", deleted: true, by: "alice" });
  F.onFactoryEvent({ type: "factory", agent: "spare", deleted: true });
  await settle(300);
  assert.ok(!dialog.open);
  assert.deepStrictEqual(listed(), ["live", "drafty", "factory-retired"]);
  assert.strictEqual($("#factory-notice").textContent, "spare was deleted by alice, so its dialog closed.");
  assert.strictEqual($("#factory-notice").getAttribute("role"), "status");
  assert.strictEqual(document.activeElement, $("#factory-new-btn"));

  // Deleted from the command line, its event naming nobody, then found by an action that
  // answers it has no draft: the same, and no error toast.
  await openAgent("drafty");
  assert.strictEqual($("#factory-notice").textContent, "", "opening another agent clears the notice");
  routes["GET /api/factory/agents/drafty"] = gone("the factory has no agent 'drafty'");
  routes["POST /api/factory/drafts/drafty/check"] = new Error("the factory has no draft 'drafty'");
  toasts.length = 0;
  await fire($("#factory-check-btn"), "click");
  assert.ok(!dialog.open);
  assert.deepStrictEqual(listed(), ["live", "factory-retired"]);
  assert.strictEqual($("#factory-notice").textContent, "drafty was deleted, so its dialog closed.");
  assert.deepStrictEqual(toasts, []);

  // A retired agent with no deletion date gets one, 90 days on, after a Cancel-first confirm.
  await openAgent("old");
  const purge = $("#factory-purge-btn");
  assert.strictEqual(purge.textContent, "Delete its releases, reports and builds 90 days from now");
  assert.strictEqual($("#factory-delete-btn"), null);
  calls.length = 0;
  await fire(purge, "click");
  assert.strictEqual(asked.title, "Delete old's releases, reports and builds 90 days from now?");
  assert.ok(asked.danger && asked.irreversible);
  assert.deepStrictEqual(posts(), []);
  answer = true;
  routes["POST /api/factory/agents/old/lifecycle"] = {};
  routes["GET /api/factory/agents/old"] = { ...old, purge_after: "2025-08-01T00:00:00Z" };
  await fire($("#factory-purge-btn"), "click");
  assert.deepStrictEqual(posts().map((c) => [c.path, c.body]), [["/api/factory/agents/old/lifecycle", { state: "retired", purge: true }]]);
  assert.strictEqual(toasts.at(-1), "old's releases, reports and builds are deleted 90 days from now");
  assert.strictEqual($("#factory-purge-btn"), null);
  assert.match($("#fpanel-overview .factory-lifecycle").textContent, /are kept for audit until 2025-08-01T00:00:00\.000Z, then deleted\./);
  assert.strictEqual(document.activeElement, $("#ftab-overview"));

  console.log("ok: an agent never released is deleted at once with Undo in its place, a refusal shows by Delete, and open pages follow a deletion");
}

// The server test held the model across a disconnect. Use its real event and
// snapshots to verify that the row becomes an openable draft on the page.
async function backgroundDraft() {
  const { elapsed, pending, event, ready, agent, draft } = JSON.parse(fs.readFileSync(0, "utf8"));
  const advance = factoryClock();
  assert.ok(elapsed > sandbox.requestLimit("/api/factory/drafts"));
  routes["GET /api/factory/agents"] = pending;
  await F.loadFactory();
  await advance(elapsed);
  const row = () => $('#factory-list [data-agent="ask"]');
  assert.match(row().textContent, /Drafting/);
  assert.ok(!row().querySelector("button"));
  routes["GET /api/factory/agents"] = ready;
  routes["GET /api/factory/agents/ask"] = agent;
  routes["GET /api/factory/drafts/ask"] = draft;
  sandbox.applyEvent(event);
  await advance(250);
  await fire(row().querySelector("button"), "click");
  assert.ok($("#factory-agent-dialog").open);
  assert.equal(F.factoryState.draft.blueprint.instructions, "Cite the source of every fact.");
}

const modes = {
  "--background": backgroundDraft,
  "--accessibility": () => require("./factory-accessibility.cjs")({
    $, document, fire, ui, F, NAME, AGENT, route, agentWith, open, release, sandbox, workMetrics,
  }),
  "--list": listCases,
  "--catalog": catalogCases,
  "--improve": improveCases,
  "--reuse": reuseCases,
  "--work": workCases,
  "--delete": deleteCases,
};
const run = (modes[process.argv[2]] ?? deploymentCases)();
run.catch((err) => {
  console.error(err);
  process.exit(1);
});
