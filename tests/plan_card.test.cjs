// A plan card (#1171): `node tests/plan_card.test.cjs overlaps` checks that many overlaps show
// as one short warning line that names no file, whose View shared files lists each with its
// files and Run after it (#2739); `actions` (#5226) that it offers each action only while the boss
// says it changes something, and `focus` where the focus goes as one goes; `issue` checks that the
// card names the plan's own issue and its plan record apart; `project` (#1158) checks that a
// project plan's card groups its pull requests by repository in the order they merge. `paused`
// and `page` (#4359) draw the cards in Tasks on tests/fake-page.cjs: a paused plan and a paused
// step say who paused them, where from when the agent says so, and when; and pausing and resuming
// name the page they are sent from. `failed` (#4569) checks that a failed step's card says why, as
// text; `kept` (#4837) that a resumed step's says what unfinished work it goes on from.
// The lines between a card's steps (#4825) are drawn on the whole page (tests/whole-page.cjs),
// with the sizes a browser would give the chips by ui/app.css's row: `lines` checks which steps
// they join and in which state; `row` that nine columns stay in one row, scrolled to the running
// step and left where the person scrolls them; `grows` that they follow a chip that grows and
// cross none; `point` that a chip pointed at or focused brings out its own; and `many` that of 50
// plans only the cards in view have a drawing, and an update that changes none draws nothing.
// `narrow` checks the card's list on a phone, each step with the steps it waits for in words and
// no drawing, and that a resize between the two forms keeps the focus; `keyboard` goes through a
// card by Tab alone: the order, each step in view with its lines out, and its actions; and `words`
// checks what a screen reader gets of each step.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");
const page = require("./fake-page.cjs");

const eol = String.fromCharCode(10);

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.on = {};
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener(type, handler) { this.on[type] = handler; }
}

const context = Object.assign(loadApp({}), {
  Node,
  document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
  state: { projects: [] },
  taskStatusText: (s) => ({ running: "Running", waiting: "Waiting", done: "Done" })[s.status],
  showStep: (id) => context.shown.push(id),
  shown: [],
});
// The page loads ui/plan-text.js before app.js: a card's links tell a GitHub issue from a work
// item in Azure Boards with it.
vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", "plan-text.js"), "utf8"), context, { filename: "plan-text.js" });
const card = vm.runInContext(
  ["const waitRequests = new Map();", "const openOverlaps = new Set();",
    "({ parts: planWaitParts, issues: planIssueLinks, pulls: planPullGroups, openOverlaps })"].join(eol), context);

const find = (node, test) => test(node) ? node : node.children.map((c) => find(c, test)).find(Boolean);
const all = (node, test) => [...(test(node) ? [node] : []), ...node.children.flatMap((c) => all(c, test))];
const direct = (node) => node.text + node.children.filter((c) => c.tag === null).map((c) => c.text).join("");

/// Tasks on the fake page, drawn by app.js's own renderTasks, with the parts these cases don't
/// look at stubbed (as in tests/plan_family.test.cjs): `show(tasks)` draws them, `requests` is
/// what the page asked of the agent, and `sandbox` the page's globals.
function tasksPage() {
  const ui = path.join(__dirname, "..", "ui");
  const requests = [];
  const sandbox = Object.assign(loadApp({}), {
    document: page.document, Node: page.Node, HTMLElement: page.Element, CSS: { escape: (s) => s },
    state: { tasks: [], runs: [], peers: [], runLinks: [], autoResumes: [] }, autoResumeEnabled: true,
    openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(),
    stepRetryRequests: new Set(), stepRetryErrors: new Map(),
    stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
    promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
    statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
    icon: () => null, ICONS: {}, renderSquads() {}, loadBadge: () => null, renderMergeCard() {}, stepMovable: () => false,
    confirmDialog: async () => true,
    toast: (message, kind) => assert.notEqual(kind, "error", message),
    api: async (url, options = {}) => {
      requests.push({ url, method: options.method ?? "GET", body: options.body && JSON.parse(options.body) });
      return {};
    },
  });
  for (const file of ["plan-text.js", "resume.js", "plan-family.js", "task-clear.js"]) {
    vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
  }
  page.mount(fs.readFileSync(path.join(ui, "index.html"), "utf8"), "section", 'aria-labelledby="tasks-h"');
  const show = (tasks) => {
    sandbox.state.tasks = tasks;
    sandbox.renderTasks();
  };
  return { sandbox, requests, show };
}

/// Plan 7's two steps, `build` running and `review` waiting, with `paused` on them: the plan's
/// pause is on every step's task, a step's on its own.
const pausedPlan = ({ plan, step } = {}) => ["build", "review"].map((name, i) => ({
  id: 70 + i, plan: 7, step: name, status: i ? "waiting" : "running", provider: "copilot", target: "helper:app",
  prompt: `${name} it`, started_ms: 1000 + i, plan_run: { actions: ["pause", "cancel"] },
  paused: { ...(plan ? { plan } : {}), ...(step && i ? { step } : {}) },
}));

/// tasksPage() with what a running plan's card offers (#5226) as the page has it: its Priority menu,
/// its waits and overlaps, and which steps can move. `plan(steps, actions)` is plan 7's tasks, a
/// step for each [status, more] and what the boss says it can be told now; `offered()` what its
/// card offers for the plan as a whole, `left()` its buttons but those on its steps' own cards, and
/// `button(label)` one of them.
function actionsPage() {
  const shown = tasksPage();
  const { sandbox } = shown;
  Object.assign(sandbox, {
    waitRequests: new Map(), openOverlaps: new Set(), stepMovable: loadApp({}).stepMovable,
    innerWidth: 1600, innerHeight: 1000, requestAnimationFrame: () => 0,
  });
  for (const file of ["menu.js", "plan-priority.js"]) {
    vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8"), sandbox, { filename: file });
  }
  const plan = (steps, actions) => steps.map(([status, more = {}], i) => ({
    id: 70 + i, plan: 7, step: `s${i}`, status, provider: "copilot", target: "helper:app", prompt: "Do it", started_ms: 1000 + i,
    ...(["running", "waiting"].includes(status) ? {} : { finished_ms: 2000 }), plan_run: { ...(actions ? { actions } : {}) }, ...more,
  }));
  const labels = ["Pause plan", "Pausing…", "Resume plan", "Priority", "Move to…", "Cancel plan", "Not a real overlap",
    "Start without waiting", "Run after it"];
  const left = () => page.document.querySelectorAll("#plan-7 button").filter((b) => !b.closest("[data-task]"));
  return {
    ...shown, plan, left,
    button: (label) => left().find((b) => b.textContent === label),
    offered: () => left().map((b) => b.textContent).filter((text) => labels.includes(text)),
    waits: [{ wait: "plan 3", text: "Waiting for plan 3 to merge", files: ["a.rs"] }],
    overlaps: [
      { files: ["ui/app.js"], pull: 5144, message: "Shares 1 file with open pull request #5144 (Docs)" },
      { files: ["ui/app.css"], plan: 6034, wait: "plan 6034", message: "Shares 1 file with plan 6034 (Card)" },
    ],
  };
}

const appCss = fs.readFileSync(path.join(__dirname, "..", "ui", "app.css"), "utf8")
  .replaceAll(String.fromCharCode(13), "");

/// What ui/app.css says of `selector`, by property; `indent` is what its rule's line starts with.
function cssOf(selector, css = appCss, indent = "") {
  const at = css.indexOf(`${eol}${indent}${selector} {`);
  assert.ok(at >= 0, `ui/app.css has a rule for ${selector}`);
  const body = css.slice(css.indexOf("{", at) + 1, css.indexOf("}", at)).replace(/\/\*[\s\S]*?\*\//g, "");
  return Object.fromEntries(body.split(";").map((rule) => rule.split(/:(.*)/s).map((part) => part.trim())).filter(([name]) => name));
}

/// The narrow form of ui/app.css's cards: the widest card that has it (`max`), its rules (`block`)
/// and what they say of a selector (`css`).
function narrowForm() {
  const [start, max] = appCss.match(/@container plan-card \(max-width: (\d+)px\) \{/)
    ?? assert.fail("ui/app.css has a form for a narrow card");
  const from = appCss.indexOf(start);
  const block = appCss.slice(from, appCss.indexOf(`${eol}}`, from));
  return { max: Number(max), block, css: (selector) => cssOf(selector, block, "  ") };
}

/// Tasks on the whole page, laid out as the row of ui/app.css lays out chips, or as its list where
/// the card is narrow: `width` is each card's width, until `resize` gives them another, and every
/// card is 200 px under the one before in a view 900 px tall. `tasks` is the agent's. Of what it
/// gives, `tall` and `wide` hold a chip's height and width by plan and step ("7:build"), 28 px and
/// as wide as its name where they have none; `under` has the steps whose Move… is under the chip,
/// not beside it;
/// `frame()` is a frame of the browser's: it tells the page's observers what got another size,
/// what came into view and what left it; `log` has each size read and each write of a drawing or
/// a scroll.
async function linesPage(tasks, { width = 700, runLinks = [] } = {}) {
  const whole = require("./whole-page.cjs");
  const { Element, context, document } = whole;
  const row = cssOf(".plan-graph");
  const narrow = narrowForm();
  const isList = () => width <= narrow.max && narrow.css(".plan-graph")["flex-direction"] === "column";
  const [across, along] = row.gap.split(" ").map(parseFloat).reverse();
  const [tall, wide] = [new Map(), new Map()];
  const under = new Set();
  const log = [];
  const view = { top: 0 };

  const graphs = () => document.querySelectorAll("#task-list .plan-graph");
  const planOf = (graph) => graph.closest(".plan-group").getAttribute("data-plan");
  /// The size of a step, with its Move… if it has one: `chip` is then the chip's own box in it.
  const partSize = (graph, part) => {
    const key = `${planOf(graph)}:${part.dataset.step}`;
    const own = { width: wide.get(key) ?? 60 + 8 * part.dataset.step.length, height: tall.get(key) ?? 28 };
    const button = part.querySelector(".chip-move");
    if (!button) return own;
    const [w, h, gap] = [56, 28, parseFloat(cssOf(".step-chip-move").gap)];
    if (isList()) own.width = width - 8 - gap - w;
    if (under.has(key)) {
      return { width: Math.max(own.width, w), height: own.height + gap + h, chip: { left: 0, top: 0, ...own } };
    }
    const height = Math.max(own.height, h);
    return { width: own.width + gap + w, height, chip: { left: 0, top: (height - own.height) / 2, ...own } };
  };
  const place = (at, part, { chip, ...size }, left, top) => {
    at.set(part, { left, top, ...size });
    if (chip) at.set(part.querySelector(".step-chip"), { ...chip, left: left + chip.left, top: top + chip.top });
  };
  /// Where the columns and chips of `graph` are in it, and how wide they are together.
  const placed = (graph) => {
    const at = new Map();
    let [x, y, bottom, right] = [4, 8, 8, 0];
    if (isList()) {
      for (const col of graph.children) {
        const from = y;
        for (const part of col.querySelectorAll("[data-step]")) {
          const size = { ...partSize(graph, part), width: width - 8 };
          place(at, part, size, x, y);
          y += size.height + 8;
        }
        at.set(col, { left: x, top: from, width: width - 8, height: y - 8 - from });
      }
      return { at, wide: width };
    }
    for (const col of graph.children) {
      const parts = col.querySelectorAll("[data-step]").map((part) => [part, partSize(graph, part)]);
      const colWide = Math.max(...parts.map(([, size]) => size.width));
      if (row["flex-wrap"] !== "nowrap" && x > 4 && x + colWide > width - 4) [x, y] = [4, bottom + along];
      let top = y;
      for (const [part, size] of parts) {
        place(at, part, size, x, top);
        top += size.height + 8;
      }
      at.set(col, { left: x, top: y, width: colWide, height: top - 8 - y });
      bottom = Math.max(bottom, top - 8);
      right = Math.max(right, x + colWide);
      x += colWide + across;
    }
    return { at, wide: right + 4 };
  };
  const sizeOf = (node) => {
    const graph = node.isConnected ? node.closest?.(".plan-graph") : null;
    if (!graph) return { left: 0, top: 0, width: 0, height: 0 };
    const top = 100 + 200 * graphs().indexOf(graph) - view.top;
    if (node === graph) return { left: 10, top, width, height: 100 };
    const box = placed(graph).at.get(node) ?? assert.fail(`no size for ${node.className}`);
    return { ...box, left: 10 + box.left - (graph._scrollLeft ?? 0), top: top + box.top };
  };
  const onGraph = (node) => node.className.split(" ").includes("plan-graph");
  Element.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (this.closest(".plan-graph")) log.push("read");
    const box = sizeOf(this);
    return { ...box, x: box.left, y: box.top, right: box.left + box.width, bottom: box.top + box.height };
  };
  for (const name of ["clientWidth", "scrollLeft"]) {
    const was = Object.getOwnPropertyDescriptor(Element.prototype, name);
    Object.defineProperty(Element.prototype, name, {
      configurable: true,
      get() {
        if (onGraph(this)) log.push("read");
        return name === "clientWidth" && onGraph(this) ? width : was.get.call(this);
      },
      set(value) {
        if (onGraph(this)) log.push("write");
        const most = onGraph(this) ? Math.max(0, placed(this).wide - width) : Infinity;
        was.set.call(this, Math.min(Math.max(0, value), most));
      },
    });
  }
  const { getComputedStyle } = context;
  context.getComputedStyle = (node) => {
    if (!onGraph(node)) return getComputedStyle(node);
    log.push("read");
    return { flexDirection: isList() ? "column" : "row" };
  };
  const make = document.createElementNS;
  document.createElementNS = (space, tag) => {
    const node = make(space, tag);
    const set = node.setAttribute;
    node.setAttribute = function setAttribute(...args) {
      set.apply(this, args);
      if (this.className.startsWith("plan-line")) log.push("write");
    };
    return node;
  };

  /// The observers of one kind, each with what it last told the page of each element.
  const observers = () => {
    const all = new Set();
    return [all, class {
      constructor(callback) {
        Object.assign(this, { callback, seen: new Map() });
        all.add(this);
      }
      observe(node) {
        if (!this.seen.has(node)) this.seen.set(node, null);
      }
      unobserve(node) {
        this.seen.delete(node);
      }
      disconnect() {
        this.seen.clear();
      }
      /// Tells the page of each element of a card's steps for which `now(node)` changed.
      tell(now, entry) {
        const changed = [...this.seen].filter(([node]) => node.closest?.(".plan-graph"))
          .map(([node, was]) => ({ node, was, is: String(now(node)) })).filter((c) => c.was !== c.is);
        for (const { node, is } of changed) this.seen.set(node, is);
        const from = log.length;
        if (changed.length) this.callback(changed.map(({ node, is }) => ({ target: node, ...entry(is) })), this);
        const did = log.slice(from);
        assert.ok(!did.includes("write") || did.lastIndexOf("read") < did.indexOf("write"),
          "every size is read before anything is written");
        return changed.length > 0;
      }
    }];
  };
  const [sizes, ResizeObserver] = observers();
  const [views, IntersectionObserver] = observers();
  Object.assign(context, { ResizeObserver, IntersectionObserver });
  const inView = (graph) => {
    const { top, width: wide } = sizeOf(graph);
    return wide > 0 && top < 900 && top + 100 > 0;
  };
  const resized = () => {
    for (let i = 0; ; i += 1) {
      assert.ok(i < 5, "what the page draws doesn't change the sizes it watches");
      const told = [...sizes].map((o) => o.tell((node) => {
        const { width: w, height } = sizeOf(node);
        return `${w}x${height}`;
      }, () => ({})));
      if (!told.includes(true)) return;
    }
  };
  const frame = () => {
    resized();
    for (const o of views) o.tell(inView, (is) => ({ isIntersecting: is === "true" }));
    resized();
  };

  /// The cards get another width, as in a pane that is resized: one that can't be scrolled as far
  /// as it was loses its scroll, and says so in the next frame.
  const resize = (to) => {
    width = to;
    const lost = graphs().filter((g) => (g._scrollLeft ?? 0) > Math.max(0, placed(g).wide - width));
    for (const g of lost) g._scrollLeft = Math.max(0, placed(g).wide - width);
    frame();
    for (const g of lost) g.dispatchEvent(new whole.Event("scroll"));
    frame();
  };
  /// Scrolls the card as little as shows its step `part` clear of the room that ui/app.css keeps at
  /// its edges.
  const scrollTo = (part) => {
    const g = part.closest(".plan-graph");
    const edge = parseFloat(row["scroll-padding-inline"]);
    const box = placed(g).at.get(part);
    const left = g._scrollLeft ?? 0;
    if (box.left < left + edge) g.scrollLeft = box.left - edge;
    else if (box.left + box.width > left + width - edge) g.scrollLeft = box.left + box.width - width + edge;
    if ((g._scrollLeft ?? 0) !== left) g.dispatchEvent(new whole.Event("scroll"));
  };
  Element.prototype.scrollIntoView = function scrollIntoView({ inline } = {}) {
    if (inline === "nearest" && this.closest(".plan-graph")) scrollTo(this);
  };
  const { matches } = Element.prototype;
  let byKeys = true;
  Element.prototype.matches = function matchesFocus(selector) {
    if (selector === ":focus-visible") return byKeys && this === document.activeElement;
    return matches.call(this, selector);
  };
  /// Moves the focus to `node` as Tab does, or the pointer (`keys` false). As Chromium does, it
  /// scrolls the card for Tab only while less than 32 px of the step show.
  const focus = (node, { keys = true } = {}) => {
    const was = document.activeElement === document.body ? null : document.activeElement;
    const part = node.closest("[data-step]");
    const g = node.closest(".plan-graph");
    const box = placed(g).at.get(part);
    const left = g._scrollLeft ?? 0;
    byKeys = keys;
    node.focus();
    if (keys && Math.min(box.left + box.width, left + width) - Math.max(box.left, left) < 32) scrollTo(part);
    const send = (type, target, relatedTarget) => target.dispatchEvent(Object.assign(new whole.Event(type), { relatedTarget }));
    if (was?.closest(".plan-graph")) send("focusout", was, node);
    send("focusin", node, was);
  };

  whole.answer("GET /api/state", {
    me: { name: "boss", profile: "boss", version: whole.version, providers: [], accounts: [], models: {}, shares: [] },
    peers: [], trusted: [], squads: [], tasks, run_links: runLinks, ignored: [], approvals: [], feed: [], seq: 1,
  });
  await whole.load();
  // Each layout of a card's lines, which only a change to the card needs.
  const layout = vm.runInContext("planLayout", context);
  const { cardLines } = layout;
  const drawings = [];
  layout.cardLines = (...args) => {
    drawings.push(args);
    return cardLines(...args);
  };
  frame();
  const graph = (plan) => graphs().find((g) => planOf(g) === String(plan));
  return {
    ...whole, drawings, focus, frame, graph, graphs, inView, log, resize, sizes, tall, under, view, views, wide,
    settled: () => assert.deepEqual(whole.pageErrors.map(String), []),
    /// The agent says `task` changed.
    async update(task) {
      context.applyEvent({ type: "task", task });
      await whole.settle();
      frame();
    },
    chip: (plan, step) => graph(plan).querySelector(`[data-step="${step}"]`),
    /// The box of each step of plan `plan`, as its drawing sees it: from its first column's corner,
    /// with its chip's own box as `chip` if it has a Move… too.
    boxes(plan) {
      const { at } = placed(graph(plan));
      const corner = at.get(graph(plan).children[0]);
      const boxOf = (node) => ({ ...at.get(node), left: at.get(node).left - corner.left, top: at.get(node).top - corner.top });
      return new Map(graph(plan).querySelectorAll("[data-step]").map((part) => {
        const chip = part.querySelector(".step-chip");
        return [part.dataset.step, chip ? { ...boxOf(part), chip: boxOf(chip) } : boxOf(part)];
      }));
    },
    drawing: (plan) => graph(plan).querySelector("svg.plan-lines"),
  };
}

/// Plan `plan`'s tasks, from `steps`: each step's status, then the steps it waits for.
const planTasks = (plan, steps, more = {}) => Object.entries(steps).map(([step, [status, ...after]], i) => ({
  id: plan * 100 + i, plan, step, status, after, title: `${step} it`, target: "helper:app", provider: "copilot",
  started_ms: 1000 + i, ...more,
}));

/// The lines of SVG path data `d`, in the order they are drawn: { from, to, by }, `by` a corner's
/// own point.
function strokes(d) {
  const all = [];
  let pen = null;
  for (const [, kind, rest] of d.matchAll(/([MLQ])([^MLQ]*)/g)) {
    const n = rest.trim().split(/[\s,]+/).map(Number);
    assert.ok(n.every(Number.isFinite), d);
    const to = { x: n.at(-2), y: n.at(-1) };
    if (kind !== "M") all.push({ from: pen, to, by: kind === "Q" ? { x: n[0], y: n[1] } : null });
    pen = to;
  }
  return all;
}

/// The steps that path data `d` joins, as "from>to": those a pen can go between, forward along
/// its lines, from a chip's right side to another's left. It goes on into a line that leaves its
/// own the way it goes, not into one that crosses it.
function joined(d, steps) {
  const all = strokes(d);
  const boxes = [...steps].map(([name, box]) => [name, box.chip ?? box]);
  const between = (v, a, b) => v >= Math.min(a, b) && v <= Math.max(a, b);
  const on = (p, from, to) => between(p.x, from.x, to.x) && between(p.y, from.y, to.y);
  const beside = (p, x, box) => Math.abs(p.x - x) < 0.01 && p.y > box.top && p.y < box.top + box.height;
  const way = (a, b) => `${Math.sign(b.x - a.x)} ${Math.sign(b.y - a.y)}`;
  const starts = (line) => way(line.from, line.by ?? line.to);
  const ends = (line) => way(line.by ?? line.from, line.to);
  const found = new Set();
  for (const [name, box] of boxes) {
    const seen = new Set();
    // Along `line` from `at` to its end, and into each line that leaves it on the way.
    const go = (at, line) => {
      if (seen.has(line)) return;
      seen.add(line);
      for (const [other, end] of boxes) if (beside(line.to, end.left, end)) found.add(`${name}>${other}`);
      for (const next of all) {
        if (next.from !== line.to && starts(next) !== ends(line)) continue;
        if (on(next.from, line.by ? line.to : at, line.to)) go(next.from, next);
        else if (!next.by && on(line.to, next.from, next.to)) go(line.to, next);
      }
    };
    for (const line of all) if (beside(line.from, box.left + box.width, box)) go(line.from, line);
  }
  return [...found].sort();
}

/// Checks that no line of the drawing `svg` goes across a chip or its Move…, but for a chip's own
/// lines, which go behind its own from the chip's side.
function crossesNone(svg, boxes) {
  const lines = svg.querySelectorAll("path").flatMap((p) => strokes(p.getAttribute("d")));
  assert.ok(lines.length > 0);
  for (const { from, to, by } of lines) {
    for (const [a, b] of by ? [[from, by], [by, to]] : [[from, to]]) {
      for (const [name, box] of boxes) {
        const { left, top, width, height } = box.chip ?? box;
        if (a.y === b.y && a.y === top + height / 2 && Math.min(a.x, b.x) >= left + width) continue;
        const over = Math.max(a.x, b.x) > box.left + 0.5 && Math.min(a.x, b.x) < box.left + box.width - 0.5
          && Math.max(a.y, b.y) > box.top + 0.5 && Math.min(a.y, b.y) < box.top + box.height - 0.5;
        assert.ok(!over, `the line ${JSON.stringify([a, b])} goes across ${name}`);
      }
    }
  }
}

/// What a card's drawing `svg` joins, by what its paths are for.
const joins = (svg, boxes) => Object.fromEntries(svg.querySelectorAll("path")
  .map((p) => [p.className.replace("plan-line ", ""), joined(p.getAttribute("d"), boxes)]));

/// A fan-out, a fan-in and a step on its own; ship also names build, which its others imply.
const FAN = {
  build: ["done"], lint: ["done", "build"], test: ["running", "build"], docs: ["waiting", "build"],
  ship: ["waiting", "lint", "test", "docs", "build"], notes: ["waiting"],
};

const cases = {
  async lines() {
    const on = await linesPage([
      ...planTasks(7, FAN),
      // A run its owner resumed as plan 9, inside its card, and a team run for a peer.
      ...planTasks(8, { one: ["done"], two: ["failed", "one"] }, { run: "r8" }),
      ...planTasks(9, { two: ["running"], three: ["waiting", "two"] }, { resumes: "r8" }),
      ...planTasks(12, { lead: ["done"], check: ["running", "lead"] }, { for_peer: "carol" }),
    ], { runLinks: [{ id: "r8" }] });
    const svg = on.drawing(7);
    assert.ok(svg, "plan 7's card has its lines");
    assert.deepEqual(joins(svg, on.boxes(7)), {
      waiting: ["docs>ship"], done: ["build>docs", "build>lint", "build>test", "lint>ship"], running: ["test>ship"],
    });
    crossesNone(svg, on.boxes(7));
    assert.equal(svg.getAttribute("aria-hidden"), "true");
    assert.equal(on.graph(7).querySelectorAll("svg").length, 1, "one drawing a card");
    // It is drawn from the corner of the first column, which holds it, but placed from the row, past
    // the row's padding: placed from the column, it would overflow that.
    assert.ok(svg.parentNode === on.graph(7).children[0]);
    assert.equal(svg.style.top, `${svg.getAttribute("viewBox").split(" ")[1]}px`);
    const [row, drawn] = [cssOf(".plan-graph"), cssOf(".plan-lines")];
    assert.deepEqual([row.position, cssOf(".plan-col").position, drawn.position], ["relative", undefined, "absolute"]);
    assert.ok(!/\.plan-col:first-child[^{}]*\{[^}]*position/.test(appCss), "the first column doesn't place it");
    assert.ok(row.padding.startsWith(`${drawn["margin-top"]} ${drawn.left} `), `${row.padding} is left out`);
    // The chips keep their names and peers, and what joins them is no longer said by columns.
    assert.deepEqual(on.graph(7).querySelectorAll(".step-chip").map((c) => c.textContent).sort(),
      Object.keys(FAN).map((name) => `${name} helper:app`).sort());
    assert.equal(on.graph(7).getAttribute("aria-label"), "Its steps in the order they can run");
    // A resumed run, the run that resumes it and a team run have theirs.
    assert.deepEqual(joins(on.drawing(8), on.boxes(8)), { done: ["one>two"] });
    assert.ok(on.$("#plan-8").contains(on.graph(9)), "plan 9 is inside plan 8's card");
    assert.deepEqual(joins(on.drawing(9), on.boxes(9)), { running: ["two>three"] });
    assert.deepEqual(joins(on.drawing(12), on.boxes(12)), { done: ["lead>check"] });

    // A step that passes changes what is drawn, and only for its card.
    on.drawings.length = 0;
    await on.update({ ...planTasks(7, FAN)[2], status: "done" });
    assert.equal(on.drawings.length, 1);
    assert.deepEqual(joins(on.drawing(7), on.boxes(7)), {
      waiting: ["docs>ship"], done: ["build>docs", "build>lint", "build>test", "lint>ship", "test>ship"],
    });
    on.settled();
    return "a card's lines join each step to those that wait for it, and no other, by state";
  },

  async row() {
    const chain = (running) => planTasks(7, Object.fromEntries(Array.from({ length: 9 }, (_, i) =>
      [`step${i + 1}`, [i + 1 < running ? "done" : i + 1 === running ? "running" : "waiting", ...(i ? [`step${i}`] : [])]])));
    const on = await linesPage(chain(6));
    const graph = () => on.graph(7);
    const shows = (step) => {
      const [box, card] = [on.chip(7, step).getBoundingClientRect(), graph().getBoundingClientRect()];
      return box.left >= card.left && box.right <= card.right;
    };
    const edges = () => ["more-left", "more-right"].filter((name) => graph().classList.contains(name));
    assert.equal(graph().children.length, 9);
    assert.deepEqual([...new Set([...on.boxes(7).values()].map((b) => b.top))], [0], "one row, nothing under the first column");
    assert.equal(cssOf(".plan-graph")["overflow-x"], "auto", "the card scrolls, not the page");
    assert.ok(shows("step6") && !shows("step1") && !shows("step9"), "scrolled to the running step");
    assert.deepEqual(edges(), ["more-left", "more-right"]);

    // The person scrolls back: an update leaves the card there, though it is made again.
    const scroll = (left) => {
      graph().scrollLeft = left;
      graph().dispatchEvent(new on.Event("scroll"));
    };
    scroll(0);
    assert.deepEqual(edges(), ["more-right"]);
    scroll(40);
    const was = graph();
    await on.update({ ...chain(6)[5], progress: { text: "Reading the code", since_ms: 5 } });
    assert.ok(graph() !== was, "the card was made again");
    assert.equal(graph().scrollLeft, 40);
    assert.deepEqual(edges(), ["more-left", "more-right"]);
    // A step that ends, or runs once more, moves nothing; another that starts comes into view.
    await on.update({ ...chain(6)[5], status: "waiting" });
    await on.update(chain(6)[5]);
    await on.update(chain(7)[5]);
    assert.equal(graph().scrollLeft, 40);
    await on.update(chain(7)[6]);
    assert.ok(shows("step7"), "the step that started is in view");
    await on.update(chain(9)[6]);
    await on.update(chain(9)[7]);
    await on.update(chain(9)[8]);
    assert.ok(shows("step9"));
    assert.deepEqual(edges(), ["more-left"], "nothing more on the right");

    // A card that moves in the list keeps the person's scroll, which the browser forgets then.
    scroll(60);
    on.context.applyEvent({ type: "task", task: planTasks(8, { one: ["running"] })[0] });
    await on.settle();
    graph().scrollLeft = 0;
    on.frame();
    assert.equal(graph().scrollLeft, 60);

    // One column is a row too: a name wider than the card shows from its start, and scrolls.
    const solo = planTasks(9, { solo: ["waiting"] })[0];
    const one = () => on.graph(9);
    const past = () => ["more-left", "more-right"].filter((name) => one().classList.contains(name));
    on.wide.set("9:solo", 900);
    await on.update(solo);
    await on.update({ ...solo, status: "running" });
    assert.equal(one().scrollLeft, 0);
    assert.deepEqual(past(), ["more-right"]);
    one().scrollLeft = 120;
    one().dispatchEvent(new on.Event("scroll"));
    const made = one();
    await on.update({ ...solo, status: "running", progress: { text: "Reading the code", since_ms: 5 } });
    assert.ok(one() !== made, "the card was made again");
    assert.equal(one().scrollLeft, 120);
    assert.deepEqual(past(), ["more-left", "more-right"]);

    // A step still in its peer's queue shows as Waiting: the card goes to the one that runs, and to
    // the queued one once that starts. One that waits and goes on hasn't started again.
    const names = Array.from({ length: 9 }, (_, i) => `part${i + 1}`);
    const parts = planTasks(10, Object.fromEntries(names.map((name, i) =>
      [name, [[1, 8].includes(i) ? "running" : "waiting", ...(i ? [names[i - 1]] : [])]])));
    const [early, late] = [parts[1], parts[8]];
    const at = () => on.graph(10).scrollLeft;
    const inRow = (step) => {
      const [box, card] = [on.chip(10, step).getBoundingClientRect(), on.graph(10).getBoundingClientRect()];
      return box.left >= card.left && box.right <= card.right;
    };
    for (const part of parts) {
      on.context.applyEvent({ type: "task", task: part === early ? { ...part, progress: { phase: "queued", text: "Queued" } } : part });
    }
    await on.settle();
    on.frame();
    assert.ok(inRow("part9") && !inRow("part2"), `scrolled to ${at()}, not to the queued step`);
    await on.update(early);
    assert.ok(inRow("part2") && !inRow("part9"), "the queued step started");
    on.graph(10).scrollLeft = 200;
    on.graph(10).dispatchEvent(new on.Event("scroll"));
    await on.update({ ...late, progress: { phase: "pull_request", waiting: "github", text: "Waiting for checks" } });
    assert.ok(on.graph(10).querySelector('[data-focus="plan-step:10:part9"]').classList.contains("waiting"));
    await on.update(late);
    assert.equal(at(), 200);
    on.settled();
    return "nine columns stay in one row, scrolled to the running step, and where the person scrolls them";
  },

  async grows() {
    // skip's line goes past the column of far, which grows into its way.
    const on = await linesPage(planTasks(7, {
      a: ["done"], near: ["running", "a"], skip: ["running", "a"], far: ["waiting", "near"], end: ["waiting", "far", "skip"],
    }));
    const data = () => on.drawing(7).querySelectorAll("path").map((p) => p.getAttribute("d"));
    const check = (what) => {
      crossesNone(on.drawing(7), on.boxes(7));
      assert.deepEqual(joins(on.drawing(7), on.boxes(7)),
        { done: ["a>near", "a>skip"], running: ["near>far", "skip>end"], waiting: ["far>end"] }, what);
      on.settled();
      return data();
    };
    const before = check("one line each");
    on.tall.set("7:far", 68);
    on.frame();
    const after = check("far three lines tall");
    assert.notDeepEqual(after, before);
    // The line into it goes to its middle, where that is now.
    const { left, top } = on.boxes(7).get("far");
    assert.ok(after.some((d) => strokes(d).some((l) => l.to.x === left && l.to.y === top + 34)), after.join(eol));
    on.tall.delete("7:far");
    on.frame();
    assert.deepEqual(check("one line again"), before);

    // A step's lines join its chip, whose middle isn't the step's while its Move… is under it.
    on.under.add("7:near").add("7:far");
    on.frame();
    const under = check("Move… under two chips").flatMap(strokes);
    for (const step of ["near", "far"]) {
      const { height, chip } = on.boxes(7).get(step);
      const middle = chip.top + chip.height / 2;
      assert.notEqual(middle, chip.top + height / 2);
      assert.ok(under.some((l) => l.to.x === chip.left && l.to.y === middle), `into ${step}`);
      assert.ok(under.some((l) => l.from.x === chip.left + chip.width && l.from.y === middle), `out of ${step}`);
    }
    return "a chip that grows to three lines moves its lines, which join the chip itself, and none goes across a chip";
  },

  async point() {
    const on = await linesPage(planTasks(7, FAN));
    const now = () => joins(on.drawing(7), on.boxes(7));
    const whole = now();
    const every = Object.values(whole).flat().sort();
    /// Checks that the states' paths hold only `mine`, and one more path the rest.
    const apart = (mine, what) => {
      const paths = on.drawing(7).querySelectorAll("path");
      assert.equal(paths[0].className, "plan-line others", `${what}: the rest is behind`);
      const { others, ...states } = now();
      assert.deepEqual(states, mine, what);
      assert.ok(others.every((line) => !Object.values(mine).flat().includes(line)), `${what}: ${others}`);
      // What the rest shares with its own lines is drawn once: together, they join all.
      assert.deepEqual(joined(paths.map((p) => p.getAttribute("d")).join(""), on.boxes(7)), every, what);
      assert.ok(paths.length <= 4);
    };
    const send = (type, target, relatedTarget = null) => target.dispatchEvent(Object.assign(new on.Event(type), { relatedTarget }));
    const name = (step) => on.chip(7, step).querySelector(".mono");
    const own = { done: ["build>test"], running: ["test>ship"] };
    send("pointerover", name("test"));
    apart(own, "test pointed at");
    // From one part of the chip to another, nothing is drawn again.
    on.log.length = 0;
    send("pointerout", name("test"), on.chip(7, "test"));
    send("pointerover", on.chip(7, "test"));
    assert.deepEqual(on.log, []);
    send("pointerout", on.chip(7, "test"), name("lint"));
    send("pointerover", name("lint"));
    apart({ done: ["build>lint", "lint>ship"] }, "lint pointed at");
    send("pointerout", name("lint"), on.graph(7));
    assert.deepEqual(now(), whole, "all of them again");

    // The keyboard's focus does the same, and keeps it on the card an update makes again.
    const button = () => on.graph(7).querySelectorAll(".step-chip").find((c) => c.textContent.startsWith("test "));
    const focused = button();
    focused.focus();
    send("focusin", focused);
    apart(own, "test focused");
    await on.update({ ...planTasks(7, FAN)[2], progress: { text: "Reading the code", since_ms: 5 } });
    const again = button();
    assert.ok(again !== focused, "its card was made again");
    assert.ok(on.document.activeElement === again, `the focus is on ${on.document.activeElement.className}`);
    apart(own, "test focused, its card made again");
    send("focusout", again);
    assert.deepEqual(now(), whole);
    // The pointer left on lint: Tab to test brings out test's, a press on test leaves lint's, and
    // so does the focus once it is gone.
    const lint = { done: ["build>lint", "lint>ship"] };
    send("pointerover", name("lint"));
    on.focus(button());
    apart(own, "test focused by Tab, lint pointed at");
    on.focus(button(), { keys: false });
    apart(lint, "test pressed, lint pointed at");
    on.focus(button());
    send("focusout", button());
    apart(lint, "only lint pointed at");
    send("pointerout", name("lint"), on.graph(7));
    // A step with no line of its own dims them all.
    send("pointerover", name("notes"));
    assert.deepEqual(now(), { others: every });
    on.settled();
    return "a chip pointed at or focused brings out its own lines and dims the rest";
  },

  async narrow() {
    const { max, block, css } = narrowForm();
    assert.equal(cssOf(".plan-group").container, "plan-card / inline-size", "by the card's width, not the window's");
    // On a phone 390 px wide, a card has about 310 px for its steps.
    const steps = { ...FAN, "sign-off": ["waiting", "ship"] };
    const on = await linesPage(planTasks(7, steps), { width: 310 });
    const graph = () => on.graph(7);
    const chip = (step) => graph().querySelectorAll(".step-chip").find((c) => c.textContent.startsWith(`${step} `));
    const listed = () => {
      const boxes = [...on.boxes(7)].sort(([, a], [, b]) => a.top - b.top);
      assert.deepEqual(boxes.map(([step]) => step), ["build", "notes", "lint", "test", "docs", "ship", "sign-off"]);
      assert.ok(boxes.every(([, b], i) => b.left === 0 && (!i || b.top > boxes[i - 1][1].top)), "one under the other");
      assert.equal(graph().querySelectorAll("svg").length, 0, "no drawing");
      assert.deepEqual(["more-left", "more-right"].filter((name) => graph().classList.contains(name)), []);
      assert.equal(graph().scrollLeft, 0);
    };
    listed();
    assert.equal(css(".plan-graph").overflow, "visible", "nothing scrolls sideways");
    assert.equal(css(".step-chip")["max-width"], "100%");
    assert.equal(css(".step-chip")["min-width"], "0");
    assert.equal(css(".plan-lines").display, "none");
    // Each step's words: the steps it waits for, with none that is implied.
    const after = (step) => chip(step).getAttribute("data-after");
    assert.deepEqual(Object.keys(steps).map((step) => [step, after(step)]), [
      ["build", null], ["lint", "after build"], ["test", "after build"], ["docs", "after build"],
      ["ship", "after lint, test and docs"], ["notes", null], ["sign-off", "after ship"],
    ]);
    assert.equal(css(".step-chip[data-after]::after").content, "attr(data-after)");
    assert.ok(!appCss.replace(block, "").includes("attr(data-after)"), "in the row, the lines say it");

    // Its pane gets wider, and narrow again: the same chip keeps the focus, with its lines out in
    // the row, and the list has no drawing left.
    const docs = chip("docs");
    on.focus(docs);
    for (const wide of [700, max + 1]) {
      on.resize(wide);
      const { others, ...own } = joins(on.drawing(7), on.boxes(7));
      assert.deepEqual(own, { waiting: ["docs>ship"], done: ["build>docs"] }, `the focused step's lines at ${wide} px`);
      assert.ok(others.length > 0);
      assert.ok(on.document.activeElement === docs && docs.isConnected);
      on.resize(max);
      listed();
      assert.ok(on.document.activeElement === docs && docs.isConnected);
    }
    // An update of the list makes the card again: a list still, and the focus where it was.
    await on.update({ ...planTasks(7, steps)[1], status: "running" });
    listed();
    assert.ok(chip("docs") !== docs && on.document.activeElement === chip("docs"));
    // A name's own hyphen doesn't break it over two lines.
    await on.update({ ...planTasks(7, steps)[5], after: ["sign-off"] });
    assert.equal(after("notes"), `after sign-${String.fromCharCode(0x2060)}off`);

    // The row is where the person scrolled it after it was a list.
    on.document.activeElement.blur();
    on.resize(max + 1);
    graph().scrollLeft = 30;
    graph().dispatchEvent(new on.Event("scroll"));
    on.resize(310);
    assert.equal(graph().scrollLeft, 0);
    on.resize(max + 1);
    assert.equal(graph().scrollLeft, 30);
    // With the focus in it, it shows that step.
    on.resize(310);
    on.focus(chip("notes"));
    on.resize(max + 1);
    const [box, card] = [on.chip(7, "notes").getBoundingClientRect(), graph().getBoundingClientRect()];
    assert.ok(box.left >= card.left + 28 && box.right <= card.right - 4, `${box.left} to ${box.right} of ${card.right}`);
    on.settled();
    return "a narrow card lists its steps, each with what it waits for in words, and a resize keeps the focus";
  },

  async keyboard() {
    const steps = { ...FAN, pack: ["waiting", "ship"], check: ["waiting", "pack"], tell: ["waiting", "check"] };
    const nine = Array.from({ length: 9 }, (_, i) => `step${i + 1}`);
    const chain = Object.fromEntries(nine.map((name, i) => [name, [i < 8 ? "done" : "running", ...(i ? [nine[i - 1]] : [])]]));
    const on = await linesPage([...planTasks(7, steps), ...planTasks(8, chain)], { width: 500 });
    const graph = (plan = 7) => on.graph(plan);
    const stops = (plan = 7) => graph(plan).querySelectorAll("button, a, [tabindex]").filter((n) => n.getAttribute("tabindex") !== "-1");
    const stepOf = (node) => node.closest("[data-step]").getAttribute("data-step");
    const every = Object.values(joins(on.drawing(7), on.boxes(7))).flat();
    /// Checks that `step` is in view with its ring, 4 px around it, clear of the card's edges and
    /// of the 24 px that fade where there is more.
    const clear = (step, plan = 7) => {
      const [box, card] = [on.chip(plan, step).getBoundingClientRect(), graph(plan).getBoundingClientRect()];
      const room = (more) => (graph(plan).classList.contains(more) ? 28 : 4);
      assert.ok(box.left - card.left >= room("more-left") && card.right - box.right >= room("more-right"),
        `${step} is ${box.left - card.left} px from the left and ${card.right - box.right} px from the right: ${graph(plan).className}`);
    };
    const reached = [];
    for (const stop of stops()) {
      on.focus(stop);
      const step = stepOf(stop);
      if (reached.at(-1) !== step) reached.push(step);
      clear(step);
      // Its own lines are out and the rest behind, on its Move… too.
      const { others, ...own } = joins(on.drawing(7), on.boxes(7));
      const mine = every.filter((line) => line.split(">").includes(step)).sort();
      assert.deepEqual(Object.values(own).flat().sort(), mine, step);
      assert.ok(others.length > 0 && others.every((line) => !mine.includes(line)), step);
    }
    assert.deepEqual(reached, ["build", "notes", "lint", "test", "docs", "ship", "pack", "check", "tell"]);
    assert.ok(reached.every((step, i) => steps[step].slice(1).every((name) => reached.indexOf(name) < i)),
      "each step comes after those it waits for");

    // Another step starts to run: the card doesn't scroll from the one with the focus.
    const at = graph().scrollLeft;
    assert.ok(at > 0);
    await on.update({ ...planTasks(7, steps)[0], status: "running" });
    assert.equal(stepOf(on.document.activeElement), "tell");
    assert.equal(graph().scrollLeft, at);
    clear("tell");

    // A step before it gets wider, as when its review shows: the one with the focus stays in view.
    on.wide.set("7:build", 300);
    on.frame();
    clear("tell");
    // One after the focused step does: the card stays where the person scrolled it.
    on.focus(stops()[0]);
    graph().scrollLeft = 200;
    graph().dispatchEvent(new on.Event("scroll"));
    on.wide.set("7:tell", 200);
    on.frame();
    assert.equal(graph().scrollLeft, 200);
    on.focus(stops().at(-1));

    // The person scrolls away from the step with the focus: an update that makes the card again
    // gives the focus back, from no other element, and leaves the card there.
    graph().scrollLeft = 0;
    graph().dispatchEvent(new on.Event("scroll"));
    const was = graph();
    await on.update({ ...planTasks(7, steps)[0], status: "running", progress: { text: "Reading the code", since_ms: 5 } });
    assert.ok(graph() !== was && on.document.activeElement === stops().at(-1), "made again, with the focus");
    stops().at(-1).dispatchEvent(Object.assign(new on.Event("focusin"), { relatedTarget: null }));
    assert.equal(graph().scrollLeft, 0);
    // Nor does a step before it that ends, and gets narrower as it loses its Move….
    const { left } = on.boxes(7).get("tell");
    await on.update({ ...planTasks(7, steps).find((t) => t.step === "ship"), status: "done" });
    assert.ok(on.boxes(7).get("tell").left < left, "the step with the focus moved in the row");
    assert.equal(stepOf(on.document.activeElement), "tell");
    assert.equal(graph().scrollLeft, 0);

    // Wide chips, there and back: Chromium leaves one where it is once 32 px of it show.
    for (const name of nine) on.wide.set(`8:${name}`, 247);
    for (const wide of [897, 717]) {
      on.resize(wide);
      for (const stop of [...stops(8), ...stops(8).reverse()]) {
        on.focus(stop);
        clear(stepOf(stop), 8);
      }
    }
    // A press of the pointer moves nothing from under it.
    const at8 = graph(8).scrollLeft;
    const cut = stops(8).find((n) => on.chip(8, stepOf(n)).getBoundingClientRect().right > graph(8).getBoundingClientRect().right);
    on.focus(cut, { keys: false });
    assert.equal(graph(8).scrollLeft, at8);

    // A chip shows its step, and its Move… asks where to. Each is a button, so Enter and Space
    // press it.
    const [chip, move] = stops().filter((n) => stepOf(n) === "tell");
    assert.deepEqual([chip.localName, move.localName], ["button", "button"]);
    assert.equal(move.getAttribute("aria-label"), "Move to another peer or squad: step tell");
    const shown = [];
    on.context.showStep = (id) => shown.push(id);
    chip.click();
    assert.deepEqual(shown, [708]);
    move.click();
    await on.settle();
    assert.ok(on.$("#move-dialog").hasAttribute("open"));
    assert.equal(on.$("#move-h").textContent, "Move step tell of plan 7");
    on.settled();
    return "Tab goes through a card's steps in the order they run, each in view with its lines out, and to their actions";
  },

  async words() {
    const on = await linesPage([
      ...planTasks(7, FAN),
      ...planTasks(8, { "draft-rule": ["done"], "write-docs": ["done"], "sign-off": ["waiting", "draft-rule", "write-docs"] }),
    ]);
    const said = (plan) => on.graph(plan).querySelectorAll(".step-chip").map((c) => c.getAttribute("aria-label"));
    assert.deepEqual(said(7), [
      "build, helper:app: Done. Show it",
      "notes, helper:app: Waiting. Show it",
      "lint, helper:app, after build: Done. Show it",
      "test, helper:app, after build: Running. Show it",
      "docs, helper:app, after build: Waiting. Show it",
      // It names build as well, which the others wait for: it has no line, and no word.
      "ship, helper:app, after lint, test and docs: Waiting. Show it",
    ]);
    assert.deepEqual(said(8), [
      "draft-rule, helper:app: Done. Show it", "write-docs, helper:app: Done. Show it",
      "sign-off, helper:app, after draft-rule and write-docs: Waiting. Show it",
    ]);
    // They are the lines' own connections.
    for (const plan of [7, 8]) {
      const lines = Object.values(joins(on.drawing(plan), on.boxes(plan))).flat().sort();
      const words = said(plan).flatMap((name) => (name.match(/, after (.*): /)?.[1].split(/, | and /) ?? [])
        .map((from) => `${from}>${name.split(",")[0]}`)).sort();
      assert.deepEqual(words, lines);
    }
    // They change as the plan does.
    await on.update({ ...planTasks(7, FAN)[5], after: ["docs"] });
    assert.ok(said(7).includes("notes, helper:app, after docs: Waiting. Show it"), said(7).join(eol));
    on.settled();
    return "a screen reader hears which steps each step waits for, as the lines show them";
  },

  async many() {
    const steps = Object.fromEntries(Array.from({ length: 12 }, (_, i) =>
      [`s${i}`, [i < 3 ? "done" : i < 5 ? "running" : "waiting", ...(i > 2 ? [`s${i - 3}`, `s${i - 2}`] : [])]]));
    const plans = Array.from({ length: 50 }, (_, i) => planTasks(i + 1, steps));
    const on = await linesPage(plans.flat());
    // The page as it opens, its lines drawn, keeps the performance check's limit on elements.
    on.frame();
    assert.ok(on.graphs().some((g) => g.querySelector("svg.plan-lines")));
    const { limit } = JSON.parse(fs.readFileSync(path.join(__dirname, "..", "e2e", "perf", "budgets.json"), "utf8"))
      .budgets.find((b) => b.id === "elements");
    const elements = on.document.getElementsByTagName("*").length;
    assert.ok(elements <= limit, `${elements} elements, of at most ${limit}`);
    // Show more draws the group's next cards, watched as the first are.
    for (let more; (more = on.$("#task-list .window-more:not([hidden])"));) more.click();
    await on.settle();
    on.frame();
    assert.equal(on.graphs().length, 50);
    const inView = () => on.graphs().filter(on.inView);
    const drawn = () => on.graphs().filter((g) => g.querySelector("svg.plan-lines"));
    const watched = (kind) => [...kind].flatMap((o) => [...o.seen.keys()]).filter((n) => n.closest?.(".plan-graph"));
    assert.ok(inView().length > 2 && inView().length < 8, `${inView().length} in view`);
    assert.ok(drawn().length === inView().length && drawn().every(on.inView), `${drawn().length} drawn`);
    assert.equal(watched(on.views).length, 50);
    assert.equal(watched(on.sizes).length, 13 * inView().length, "only the cards in view are measured as they change");

    // The agent says the same again: nothing is measured, laid out or drawn.
    const [first] = drawn();
    const plan = Number(first.closest(".plan-group").dataset.plan);
    const task = plans[plan - 1][3];
    const quiet = () => {
      on.log.length = 0;
      on.drawings.length = 0;
    };
    quiet();
    await on.update({ ...task });
    assert.deepEqual([on.log, on.drawings.length], [[], 0]);
    // It says what a step does now: its card is made again, with the drawing it had.
    const svg = on.drawing(plan);
    await on.update({ ...task, progress: { text: "Reading the code", since_ms: 5 } });
    assert.ok(on.graph(plan) !== first, "its card was made again");
    assert.ok(on.drawing(plan) === svg, "with the same drawing");
    assert.deepEqual([on.log.filter((l) => l === "write"), on.drawings.length], [[], 0]);

    // Scrolled, the cards that came into view have theirs, and those that left it none.
    on.view.top = 4000;
    on.frame();
    assert.ok(inView().length > 2 && !on.inView(on.graph(plan)));
    assert.ok(drawn().length === inView().length && drawn().every(on.inView), `${drawn().length} drawn`);
    // Cards that go are watched no more.
    on.context.gone = new Set(plans.slice(0, 45).flat().map((t) => t.id));
    vm.runInContext("state.tasks = state.tasks.filter((t) => !gone.has(t.id)); renderTasks();", on.context);
    await on.settle();
    on.view.top = 0;
    on.frame();
    assert.equal(on.graphs().length, 5);
    assert.equal(watched(on.views).length, 5);
    assert.ok([...watched(on.views), ...watched(on.sizes)].every((n) => n.isConnected));
    assert.ok(drawn().length === inView().length && drawn().every(on.inView), `${drawn().length} drawn`);
    // Nor is one that the filters hide with all the others, in view or not, until it shows again.
    assert.ok(inView().length < 5);
    const low = on.$('#task-filter-host [data-param="priority"][data-chip="low"]');
    low.click();
    await on.settle();
    assert.equal(on.graphs().length, 0);
    assert.deepEqual([watched(on.views).length, watched(on.sizes).length], [0, 0]);
    low.click();
    await on.settle();
    on.frame();
    assert.equal(watched(on.views).length, on.graphs().length);
    assert.ok(drawn().length > 0 && drawn().length === inView().length && drawn().every(on.inView), `${drawn().length} drawn`);
    on.settled();
    return "of 50 plans only the cards in view have lines, and an update that changes none draws nothing";
  },

  paused() {
    const { show } = tasksPage();
    const lines = () => page.document.querySelectorAll(".plan-paused");
    const plan = "No step that hasn't started starts until you resume the plan; steps already running finish.";
    const step = "It doesn't start until you resume it; the steps after it wait.";
    const by = { by: "you", at_ms: 5 };
    for (const [from, said] of [
      ["from the web UI, Tasks page", "Paused by you, from the web UI, Tasks page · T5. "],
      ["from the CLI", "Paused by you, from the CLI · T5. "],
      // An agent that doesn't say where from: as before.
      [undefined, "Paused by you · T5. "],
      [null, "Paused by you · T5. "],
      ["", "Paused by you · T5. "],
      ["<img src=x onerror=alert(1)><b>web</b>", "Paused by you, <img src=x onerror=alert(1)><b>web</b> · T5. "],
    ]) {
      for (const [pause, means] of [[{ plan: { ...by, from } }, plan], [{ step: { ...by, from } }, step]]) {
        show(pausedPlan(pause));
        assert.deepEqual(lines().map((line) => line.textContent), [said + means]);
        const [line] = lines();
        // Text only, beside the badge: nothing in it is read as markup, and no name of its own
        // replaces what it shows for a screen reader.
        assert.deepEqual(line.querySelectorAll("*").map((n) => n.className), ["badge paused"]);
        for (const name of ["aria-label", "aria-hidden", "title"]) assert.equal(line.getAttribute(name), null);
      }
    }
    // Each says where its own pause came from.
    show(pausedPlan({ plan: { ...by, from: "from the CLI" }, step: by }));
    assert.deepEqual(lines().map((line) => line.textContent),
      [`Paused by you, from the CLI · T5. ${plan}`, `Paused by you · T5. ${step}`]);
    return "a paused plan and a paused step say where the pause came from, as text, when the agent says so";
  },

  async page() {
    const { sandbox, requests, show } = tasksPage();
    const by = { by: "you", at_ms: 5 };
    const press = async (key, label) => {
      const button = page.document.querySelector(`[data-pause="${key}"]`);
      assert.equal(button.textContent, label);
      requests.length = 0;
      await page.fire(button, "click");
      for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setImmediate(resolve));
      return requests;
    };
    const sent = (url, body) => [{ url, method: "POST", body }];
    const tasks = { page: "tasks" };
    // The composer's other modes, and a page that hasn't chosen one yet.
    for (const mode of [undefined, "chat", "plan"]) {
      sandbox.state.mode = mode;
      show(pausedPlan());
      assert.deepEqual(await press("7:", "Pause plan"), sent("/api/plans/7/pause", tasks));
      assert.deepEqual(await press("7:review", "Hold step"), sent("/api/plans/7/steps/review/pause", tasks));
      assert.deepEqual(await press("7:build", "Stop step"), sent("/api/plans/7/steps/build/pause", tasks));
      show(pausedPlan({ plan: by, step: by }));
      assert.deepEqual(await press("7:", "Resume plan"), sent("/api/plans/7/resume", tasks));
      assert.deepEqual(await press("7:review", "Resume step"), sent("/api/plans/7/steps/review/resume", tasks));
    }
    // A merge hold, which goes through the same request, names no page.
    requests.length = 0;
    await sandbox.setPause(7, "review", { pause: true, busy: "Holding…", merge: true });
    assert.deepEqual(requests, sent("/api/plans/7/steps/review/hold", undefined));
    return "pausing and resuming a plan and a step from Tasks name the Tasks page";
  },

  /// A failed step (#4569) as `GET /api/state` sums it up (its `reason`, no output), then its
  /// whole error from `GET /api/tasks/ID` once its details open.
  async failed() {
    const { sandbox, show } = tasksPage();
    sandbox.openPlans.set(8, true); // A plan that ended is closed until you open it.
    vm.runInContext(fs.readFileSync(path.join(__dirname, "..", "ui", "markdown.js"), "utf8"), sandbox, { filename: "markdown.js" });
    const step = { id: 80, plan: 8, step: "ask", status: "failed", provider: "copilot", target: "helper:app", started_ms: 1000, finished_ms: 2000 };
    const markup = "<img src=x onerror=alert(1)><b>no</b> [link](https://example.com) **bold**";
    for (const output of [
      `Not done: ${markup}`,
      `Its answer doesn't match expect=*done*\n\nIts answer:\n\n${markup}\n\n# Heading\n\`\`\`\n<script>alert(2)</script>`,
    ]) {
      const [reason] = output.split("\n");
      sandbox.api = async (url) => {
        assert.equal(url, "/api/tasks/80");
        return { ...step, prompt: "Ask it", output };
      };
      sandbox.openTaskDetails().clear();
      show([{ ...step, title: "Ask it", has_output: true, reason }]);
      const card = page.document.querySelector("#task-80");
      const why = card.querySelector(".task-why");
      assert.equal(why.textContent, reason);
      assert.equal(why.querySelectorAll("*").length, 0);

      const details = card.querySelector(".task-details");
      details.open = true;
      await page.fire(details, "toggle");
      for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setImmediate(resolve));
      const result = details.querySelector(".result");
      assert.equal(result.querySelector("code").textContent.trimEnd(), output);
      for (const tag of ["img", "b", "a", "strong", "script", "h1"]) {
        assert.equal(card.querySelectorAll(`.task-why ${tag}, .result ${tag}`).length, 0, tag);
      }
    }
    show([{ ...step, title: "Ask it", status: "done", has_output: true }]);
    assert.equal(page.document.querySelector("#task-80 .task-why"), null);
    return "a failed step's card says why it failed, as text";
  },

  /// The card of a resumed step (#4837) says what unfinished work it goes on from, or why it
  /// starts over, as text.
  kept() {
    const { show } = tasksPage();
    const markup = "<img src=x onerror=alert(1)><b>w</b>";
    const work = (how, more = {}) => ({ edits: 87, member: "belton-devbox", how, reason: null, ...more });
    for (const [kept_work, said] of [
      [work("member"), "Goes on from 87 edits kept on belton-devbox"],
      [work("member", { edits: 1 }), "Goes on from 1 edit kept on belton-devbox"],
      [work("patch"), "Goes on from 87 edits kept on belton-devbox, handed on as a patch"],
      [work("over", { member: markup, reason: `${markup} is offline` }),
        `Starts over, without the 87 edits kept on ${markup}: ${markup} is offline`],
      [undefined, null],
    ]) {
      const [build, review] = pausedPlan();
      // Where GET /api/tasks has it: on the step's card.
      show([{ ...build, card: { ...build.card, kept_work } }, review]);
      const lines = page.document.querySelectorAll(".step-kept");
      assert.deepEqual(lines.map((line) => line.textContent), said ? [said] : []);
      if (!said) continue;
      assert.equal(lines[0].closest(".task").id, "task-70");
      assert.equal(lines[0].querySelectorAll("*").length, 0);
    }
    return "a resumed step's card says what work it goes on from, or why it starts over, as text";
  },

  /// What plan 7's card offers (#5226) goes by what the boss says it can be told now, for each row
  /// of the rules and as its last step starts.
  actions() {
    const { show, offered, plan, waits, overlaps, left } = actionsPage();
    const pull = { pull_request: true, pull: { number: 9, url: "https://github.com/acme/app/pull/9" } };
    const paused = { plan: { by: "you", at_ms: 5 } };
    const every = ["run_after", "start_without_waiting", "not_overlap", "pause", "move", "priority", "cancel"];
    for (const [what, steps, actions, buttons, moves = 0] of [
      ["two steps to start, which wait", [["waiting", { paused: { waits, overlaps } }], ["waiting"]], every,
        ["Pause plan", "Priority", "Move to…", "Cancel plan", "Not a real overlap", "Start without waiting", "Run after it"], 2],
      ["one step to start", [["done"], ["waiting"]], ["run_after", "pause", "priority", "cancel"],
        ["Pause plan", "Priority", "Cancel plan"], 1],
      ["two steps run", [["running"], ["running"]], ["move", "cancel"], ["Move to…", "Cancel plan"], 2],
      ["its last step runs", [["done"], ["running"]], ["cancel"], ["Cancel plan"], 1],
      ["its last step may wait for room again", [["done"], ["running"]], ["priority", "cancel"], ["Priority", "Cancel plan"], 1],
      ["its pull request step runs", [["done"], ["running", pull]], ["pause", "cancel"], ["Pause plan", "Cancel plan"], 1],
      ["paused, its last step runs", [["done"], ["running", { paused }]], ["cancel"], ["Resume plan", "Cancel plan"], 1],
      ["the boss hasn't said yet", [["waiting", { paused: { waits, overlaps } }], ["waiting"]], undefined, ["Cancel plan"], 2],
      ["it ended", [["done"], ["failed"]], undefined, []],
      ["a team run it leads", [["running", { for_peer: "carol" }]], undefined, []],
    ]) {
      show(plan(steps, actions));
      assert.deepEqual(offered(), buttons, what);
      assert.equal(left().filter((b) => b.textContent === "Move…").length, moves, `${what}: each step's own Move…`);
    }

    // Its last step starts, then the overlaps end: one line says what may conflict, then none.
    const warning = () => page.document.querySelector("#plan-7 .plan-overlap")?.children[0].textContent ?? null;
    show(plan([["waiting", { paused: { overlaps } }]], ["run_after", "pause", "priority", "cancel"]));
    assert.match(warning(), /^WarningFile overlap: 1 plan and 1 pull request\./);
    assert.ok(offered().includes("Run after it"));
    show(plan([["running", { paused: { overlaps } }]], ["cancel"]));
    assert.equal(warning(), "WarningIts pull request may conflict with #5144 and plan 6034.");
    assert.deepEqual(offered(), ["Cancel plan"]);
    show(plan([["running"]], ["cancel"]));
    assert.equal(warning(), null);
    return "a plan's card offers each action only while the boss says it changes something";
  },

  /// Where the focus goes as an action of plan 7's card does (#5226).
  async focus() {
    const { sandbox, show, plan, waits, overlaps, button } = actionsPage();
    const title = () => page.document.querySelector("#plan-7 .plan-head .task-title");
    const active = () => page.document.activeElement;
    const settle = async () => {
      for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setImmediate(resolve));
    };
    const all = ["run_after", "start_without_waiting", "not_overlap", "pause", "move", "priority", "cancel"];
    const before = () => show(plan([["waiting", { paused: { waits, overlaps } }], ["waiting"]], all));
    const after = (actions = ["cancel"]) => show(plan([["done"], ["running", { paused: { overlaps } }]], actions));

    // The action that had it goes: to the card's heading, which keeps it as the card changes again.
    for (const label of ["Pause plan", "Priority", "Move to…", "Not a real overlap", "Start without waiting", "Run after it"]) {
      before();
      button(label).focus();
      after();
      assert.equal(button(label), undefined, label);
      assert.equal(active(), title(), label);
      show(plan([["done"], ["running"]], ["priority", "cancel"]));
      assert.equal(active(), title(), `${label}: after another change`);
    }
    assert.equal(title().getAttribute("tabindex"), "-1", "not a stop for Tab");

    // One that stays keeps it, and so does what is outside the card.
    before();
    button("Cancel plan").focus();
    after();
    assert.equal(active(), button("Cancel plan"));
    const outside = page.document.querySelector("#plans-btn");
    before();
    outside.focus();
    after();
    assert.equal(active(), outside);
    // With the focus nowhere, it isn't taken to the card.
    before();
    page.document.activeElement = page.document.body;
    after();
    assert.notEqual(active(), title());

    // While its request goes, Pause plan is busy. Gone before the answer, it isn't left busy: the
    // heading has the focus, unless the person went on to something else.
    for (const wentOn of [false, true]) {
      let answer;
      sandbox.api = () => new Promise((resolve) => { answer = resolve; });
      before();
      button("Pause plan").focus();
      const pausing = page.fire(button("Pause plan"), "click");
      await settle();
      assert.deepEqual([active().textContent, active().getAttribute("aria-disabled")], ["Pausing…", "true"]);
      after();
      assert.equal(button("Pausing…"), undefined);
      assert.equal(active(), title());
      if (wentOn) outside.focus();
      answer({});
      await pausing;
      await settle();
      assert.equal(active(), wentOn ? outside : title());
    }

    // Still there after the answer, it has the focus only if the person didn't go on.
    for (const label of ["Pause plan", "Run after it"]) {
      let answer;
      sandbox.api = () => new Promise((resolve) => { answer = resolve; });
      before();
      button(label).focus();
      const sending = page.fire(button(label), "click");
      await settle();
      outside.focus();
      answer({});
      await sending;
      await settle();
      assert.ok(button(label));
      assert.equal(active(), outside, label);
    }
    return "an action that goes gives its focus to its card's heading, and nothing else loses it";
  },

  overlaps() {
    // Plan 290 (#1168, #2739): eleven running plans and two open pull requests change the
    // same files, long paths among them, and several change the same file. Plan 284's open
    // pull request #1167 changes ui/app.css for sure, so that file comes first in its list.
    const long = "ui/app/components/plan-card/overlaps/very/deeply/nested/folder/with-a-long-file-name.js";
    const overlaps = [
      { files: ["docs/ux-guidelines.md", "ui/app.css"], plan: 241, wait: "plan 241",
        message: "Shares 2 files with plan 241 (Guidelines)" },
      { files: ["README.md", "ui/app.css"], plan: 284, pull: 1167, wait: "plan 284", sure: { "ui/app.css": 1 },
        message: "Shares 2 files with plan 284 (open pull request #1167)" },
      ...Array.from({ length: 9 }, (_, i) => ({
        files: [long, "ui/app.css"], plan: 300 + i, wait: `plan ${300 + i}`,
        message: `Shares 2 files with plan ${300 + i} (Plan ${300 + i})`,
      })),
      { files: ["README.md"], pull: 1090,
        message: "Shares 1 file with open pull request #1090 (Docs)" },
      { files: [long], pull: 1091,
        message: "Shares 1 file with open pull request #1091 (Card)" },
    ];
    const plan_run = { actions: ["run_after"] };
    const parts = card.parts(290, [{ id: 1, plan: 290, status: "waiting", paused: { overlaps }, plan_run }]);
    assert.equal(parts.length, 1, "one part, not a row per overlap");
    const [box] = parts;
    const line = box.children[0];
    assert.equal(line.tag, "p");
    assert.equal(find(line, (n) => n.className === "badge warn").textContent, "Warning");
    // Collapsed, the warning counts who it shares files with, and names no file.
    assert.equal(line.textContent,
      "WarningFile overlap: 11 plans and 2 pull requests. Non-blocking — their pull requests may conflict.");
    assert.equal(find(line, (n) => n.tag === "button"), undefined, "no Run after it on the line");
    assert.equal(find(line, (n) => n.tag === "code"), undefined, "no file on the line");

    // View shared files: what Run after it does, and each plan or pull request under its own
    // line, with Run after it (not for a pull request the plan can't wait for) and its files
    // as code.
    const details = box.children[1];
    assert.equal(details.tag, "details");
    assert.equal(details.attrs.open, undefined, "closed at first");
    assert.equal(details.children[0].tag, "summary");
    assert.equal(details.children[0].textContent, "View shared files");
    assert.ok(direct(details.children[1]).includes(
      "Run after it holds this plan's steps that haven't started until that plan or pull request has merged"));
    const list = details.children[2];
    assert.equal(list.className, "plan-overlaps");
    const rows = list.children;
    assert.equal(rows.length, 13, "every plan and pull request");
    assert.deepEqual(rows.map((row) => row.children[0].textContent.split(".")[0]), overlaps.map((o) => o.message));
    const buttons = rows.map((row) => find(row.children[0], (n) => n.tag === "button"));
    assert.deepEqual(buttons.map((b) => b?.textContent), [...Array(11).fill("Run after it"), undefined, undefined]);
    assert.equal(buttons[1].attrs["aria-label"], "Run after it: wait for plan 284");
    assert.equal(buttons[1].attrs.title, "No step that hasn't started starts until plan 284 has merged");
    const files = rows.map((row) => row.children[1]);
    assert.ok(files.every((ul) => ul.tag === "ul" && ul.className === "plan-overlap-files"));
    assert.equal(files[1].attrs["aria-label"], "Files shared with plan 284, #1167");
    const shown = files.map((ul) => ul.children.map((li) => find(li, (n) => n.tag === "code").textContent));
    assert.deepEqual(shown[0], ["docs/ux-guidelines.md", "ui/app.css"]);
    assert.deepEqual(shown[1], ["ui/app.css", "README.md"], "the file changed for sure first");
    assert.deepEqual(shown[2], [long, "ui/app.css"]);
    assert.deepEqual(shown.slice(-2), [["README.md"], [long]]);

    // Opened, it stays open when the card is drawn again.
    details.open = true;
    details.on.toggle();
    const again = card.parts(290, [{ id: 1, plan: 290, status: "waiting", paused: { overlaps }, plan_run }]);
    assert.equal(again[0].children[1].attrs.open, "");
    assert.ok(card.openOverlaps.has(290));

    // A single overlap reads as one too.
    const one = card.parts(7, [{ id: 2, plan: 7, status: "waiting", paused: { overlaps: [overlaps[11]] }, plan_run }]);
    assert.equal(one[0].children[0].textContent,
      "WarningFile overlap: 1 pull request. Non-blocking — their pull requests may conflict.");
    return "many overlaps show as one short line; View shared files lists each with its files and Run after it";
  },

  issue() {
    const record = { number: 996, url: "https://github.com/acme/app/issues/996" };
    const own = { number: 1168, url: "https://github.com/acme/app/issues/1168" };
    const sub = { number: 1200, url: "https://github.com/acme/app/issues/1200" };
    // Plan 290: its step names #1168 (issue=); the boss keeps its record in #996 (track:).
    const links = card.issues([
      { step: "review", issue: sub, plan_issue: record },
      { step: "fix", issue: own, plan_issue: record, shape: { named_issue: true } },
    ]).filter(Boolean);
    assert.deepEqual(Array.from(links, (a) => a.textContent), ["Issue #1168", "Plan record #996"]);
    assert.equal(links[0].attrs.href, own.url);
    assert.equal(links[1].attrs.href, record.url);
    // Each named with what it says first, then what it is.
    assert.equal(links[0].attrs["aria-label"], "Issue #1168: the issue this plan is for, on GitHub (opens a new tab)");
    assert.equal(links[1].attrs["aria-label"], "Plan record #996: the issue where the boss keeps the plan's record, on GitHub (opens a new tab)");
    // A plan without an issue of its own: its run's issue is its Issue, as before.
    const plain = card.issues([{ step: "a", issue: sub, plan_issue: record }]).filter(Boolean);
    assert.deepEqual(Array.from(plain, (a) => a.textContent), ["Issue #996"]);
    assert.equal(plain[0].attrs["aria-label"], "Issue #996: the plan's issue, on GitHub (opens a new tab)");
    // Untracked: none.
    assert.equal(card.issues([{ step: "a" }]).length, 0);
    return "a plan card names its own issue and its plan record apart";
  },

  project() {
    // Project shop: its changes land in acme/infra, then acme/api, then acme/web.
    context.state.projects = [{
      name: "shop", tracker: "acme/api",
      repos: ["acme/infra", "acme/api", "acme/web"].map((repo) => ({ repo, folders: [] })),
    }];
    const shape = (repo) => ({ project: "shop", repo });
    const pull = (number, repo) => ({ number, url: `https://github.com/${repo}/pull/${number}` });
    // As the plan lists them: the web app's first, then the API's and the infrastructure's.
    const steps = [
      { id: 11, step: "web", status: "done", shape: shape("acme/web") },
      { id: 12, step: "web-pr", status: "waiting", pull_request: true, shape: shape("acme/web") },
      { id: 13, step: "api", status: "done", shape: shape("acme/api") },
      { id: 14, step: "api-pr", status: "running", pull_request: true, shape: shape("acme/api"),
        pull: pull(41, "acme/api"), progress: { merge_queue: "1st in the merge queue for acme/api" } },
      { id: 15, step: "infra-pr", status: "done", pull_request: true, shape: shape("acme/infra"),
        pull: pull(7, "acme/infra") },
    ];
    const box = card.pulls(steps);
    assert.equal(box.children[0].textContent, "Project shop: its pull requests by repository, in the order they merge");
    // Each repository's pull requests under it, in the order the project's changes land.
    const repos = box.children[1].children;
    assert.deepEqual(repos.map((li) => li.children[0].textContent), ["acme/infra", "acme/api", "acme/web"]);
    assert.deepEqual(repos.map((li) => li.children[1].children.map((row) => row.textContent)), [
      ["Step infra-pr · Done · #7"],
      ["Step api-pr · Running · #41 · 1st in the merge queue for acme/api"],
      ["Step web-pr · Waiting"],
    ]);
    const link = find(repos[1], (n) => n.attrs.target === "_blank");
    assert.equal(link.attrs.href, "https://github.com/acme/api/pull/41");
    // A step's name shows it on the card.
    const step = find(repos[2], (n) => n.tag === "a");
    step.on.click({ preventDefault() {} });
    assert.deepEqual(context.shown, [12]);

    // A repository the project doesn't list (it changed since) comes last; a plan outside a
    // project, or with no pull request step, has no such part.
    const moved = [{ ...steps[1], shape: shape("acme/old") }, steps[3]];
    assert.deepEqual(card.pulls(moved).children[1].children.map((li) => li.children[0].textContent), ["acme/api", "acme/old"]);
    assert.equal(card.pulls(steps.map(({ shape: _, ...s }) => s)), null);
    assert.equal(card.pulls([steps[0], steps[2]]), null);

    // The project's repositories may name their hosts (#4183), as each step's says its own.
    const named = (host, slug) => ({ repo: `${host}/${slug}`, slug, host, folders: [] });
    const on = (host, step) => ({ ...step, shape: { ...step.shape, repo_host: host } });
    const groups = (list) => card.pulls(list).children[1].children.map((li) =>
      [li.children[0].textContent, li.children[1].children.map((row) => find(row, (n) => n.tag === "a").textContent)]);
    context.state.projects[0].repos = ["infra", "api", "web"].map((name) => named("acme.ghe.com", `acme/${name}`));
    assert.deepEqual(groups(steps.map((s) => on("acme.ghe.com", s))),
      [["acme/infra", ["Step infra-pr"]], ["acme/api", ["Step api-pr"]], ["acme/web", ["Step web-pr"]]]);

    // One owner/repo on two hosts is two repositories, each in its own place, its host shown.
    const [web, api] = [steps[1], steps[3]];
    const twice = [on("github.com", { ...web, step: "public-pr" }), on("github.com", api),
      on("Acme.ghe.com", { ...web, step: "work-pr" })];
    context.state.projects[0].repos = [named("acme.ghe.com", "acme/web"), named("github.com", "acme/api"), named("github.com", "acme/web")];
    assert.deepEqual(groups(twice), [
      ["Acme.ghe.com/acme/web", ["Step work-pr"]], ["acme/api", ["Step api-pr"]], ["github.com/acme/web", ["Step public-pr"]],
    ]);
    // Named without a host, it is both, in one place; one on a host the project doesn't name is last.
    context.state.projects[0].repos = [{ repo: "acme/web", slug: "acme/web", host: null, folders: [] }, named("github.com", "acme/api")];
    assert.deepEqual(groups(twice).map(([repo]) => repo), ["github.com/acme/web", "Acme.ghe.com/acme/web", "acme/api"]);
    context.state.projects[0].repos = [named("other.ghe.com", "acme/web"), named("github.com", "acme/api")];
    assert.deepEqual(groups(twice.slice(0, 2)).map(([repo]) => repo), ["acme/api", "acme/web"]);
    // Azure Repos has several hosts for one repository.
    const boards = (host, step) => on(host, { ...web, step, shape: shape("acme/shop/web") });
    assert.deepEqual(groups([boards("dev.azure.com", "a"), boards("acme.visualstudio.com", "b")]),
      [["acme/shop/web", ["Step a", "Step b"]]]);
    return "a project plan's card groups its pull requests by repository in the order they merge";
  },
};

const which = process.argv[2];
assert.ok(cases[which], `say which case to run: ${Object.keys(cases).join(" or ")}`);
(async () => console.log(`ok: ${await cases[which]()}`))().catch((err) => {
  console.error(err);
  process.exit(1);
});
