// Cases for the page's layout (ui/layout.js), run by tests/ui.rs: "state" runs the pure layout
// functions (collapse, expand, maximize, resize, the cards, the message box and the tabs) and
// how the layout is kept in, read from and cleared from the browser's storage; "page" runs
// initLayout on ui/index.html's own layout (tests/fake-page.cjs), with app.js's $, el and icon,
// and works its buttons, borders and tabs as a person would, by click, key and drag.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const layoutJs = fs.readFileSync(path.join(ui, "layout.js"), "utf8");
const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

/** A browser's localStorage: what was kept, by key. */
function storage(kept = {}) {
  const items = new Map(Object.entries(kept));
  return {
    items,
    getItem: (k) => (items.has(k) ? items.get(k) : null),
    setItem: (k, v) => items.set(k, String(v)),
    removeItem: (k) => items.delete(k),
  };
}

function load(sandbox) {
  vm.createContext(sandbox);
  vm.runInContext(layoutJs, sandbox, { filename: "layout.js" });
  return sandbox;
}

function stateCases() {
  const L = load({ JSON, Number, Math, Array, Set });
  const run = (code) => vm.runInContext(code, L);
  const fresh = run("layoutDefault()");
  assert.deepEqual(JSON.parse(JSON.stringify(fresh)), {
    left: { collapsed: false, width: null }, right: { collapsed: false, width: null },
    maximized: null, composer: { collapsed: false, height: null }, cards: [], tab: "main",
  });

  // Collapse and expand a side pane; the other one doesn't change, and nothing is changed in
  // place.
  const collapsed = L.layoutToggle(fresh, "left");
  assert.equal(collapsed.left.collapsed, true);
  assert.equal(collapsed.right.collapsed, false);
  assert.equal(fresh.left.collapsed, false, "the layout it was given stays as it was");
  assert.equal(L.layoutToggle(collapsed, "left").left.collapsed, false);

  // Maximize: one pane at a time, again to share the page; a collapsed pane expands to fill
  // it, and a maximized pane that collapses no longer fills the page.
  const big = L.layoutMaximize(collapsed, "left");
  assert.equal(big.maximized, "left");
  assert.equal(big.left.collapsed, false);
  assert.equal(L.layoutMaximize(big, "main").maximized, "main");
  assert.equal(L.layoutMaximize(big, "left").maximized, null);
  const folded = L.layoutToggle(L.layoutMaximize(fresh, "right"), "right");
  assert.equal(folded.maximized, null);
  assert.equal(folded.right.collapsed, true);
  assert.equal(L.layoutToggle(L.layoutMaximize(fresh, "main"), "left").maximized, "main");

  // Resize within the limits and the room there is.
  assert.equal(L.layoutResize(fresh, "left", 300.4, 1000).left.width, 300);
  assert.equal(L.layoutResize(fresh, "left", 10, 1000).left.width, 220, "not below its smallest");
  assert.equal(L.layoutResize(fresh, "left", 2000, 1000).left.width, 640, "not above its largest");
  assert.equal(L.layoutResize(fresh, "right", 700, 500).right.width, 500, "not wider than the room");
  assert.equal(L.layoutResize(fresh, "right", 700, 100).right.width, 260, "its smallest when there's no room");
  assert.equal(L.layoutResize(fresh, "composer", 400, undefined).composer.height, 400);
  assert.equal(L.layoutResize(fresh, "composer", 4000, undefined).composer.height, 720);

  // Cards, the message box and the narrow screen's tabs.
  const card = L.layoutToggleCard(fresh, "trust");
  assert.deepEqual([...card.cards], ["trust"]);
  assert.deepEqual([...L.layoutToggleCard(card, "trust").cards], []);
  assert.equal(L.layoutToggleComposer(fresh).composer.collapsed, true);
  assert.equal(L.layoutToggleComposer(L.layoutToggleComposer(fresh)).composer.collapsed, false);
  assert.equal(L.layoutTab(fresh, "right").tab, "right");
  assert.equal(L.layoutTab(fresh, "elsewhere").tab, "main");

  // Kept, read back as it was, and cleared by Reset.
  const store = storage();
  let layout = L.layoutResize(L.layoutToggle(fresh, "right"), "left", 420, 2000);
  layout = L.layoutMaximize(L.layoutToggleCard(L.layoutToggleComposer(layout), "plans"), "main");
  layout = L.layoutResize(L.layoutTab(layout, "left"), "composer", 260, 800);
  L.layoutWrite(store, layout);
  assert.deepEqual(JSON.parse(store.getItem("proofkin-layout")), JSON.parse(JSON.stringify(layout)));
  assert.deepEqual(JSON.parse(JSON.stringify(L.layoutRead(store))), JSON.parse(JSON.stringify(layout)));
  const reset = L.layoutReset(store);
  assert.equal(store.getItem("proofkin-layout"), null, "Reset forgets the kept layout");
  assert.deepEqual(JSON.parse(JSON.stringify(reset)), JSON.parse(JSON.stringify(fresh)));
  assert.deepEqual(JSON.parse(JSON.stringify(L.layoutRead(store))), JSON.parse(JSON.stringify(fresh)));

  // What was kept by another version, or broken, takes the defaults; sizes keep their limits.
  const read = (text) => JSON.parse(JSON.stringify(L.layoutRead(storage({ "proofkin-layout": text }))));
  assert.deepEqual(read("{not json"), JSON.parse(JSON.stringify(fresh)));
  assert.deepEqual(read("[1, 2]"), JSON.parse(JSON.stringify(fresh)));
  const odd = read(JSON.stringify({
    left: { collapsed: "yes", width: 99999 }, right: { width: "wide" }, maximized: "everything",
    composer: { collapsed: true, height: 1 }, cards: ["peers", 3, "<b>", "peers"], tab: "nowhere",
  }));
  assert.deepEqual(odd, {
    left: { collapsed: false, width: 640 }, right: { collapsed: false, width: null }, maximized: null,
    composer: { collapsed: true, height: 120 }, cards: ["peers"], tab: "main",
  });
  // A browser that refuses to keep anything still has a layout.
  const refusing = { getItem: () => { throw new Error("denied"); }, setItem: () => { throw new Error("full"); },
    removeItem: () => { throw new Error("denied"); } };
  L.layoutWrite(refusing, layout);
  assert.deepEqual(JSON.parse(JSON.stringify(L.layoutRead(refusing))), JSON.parse(JSON.stringify(fresh)));
  assert.deepEqual(JSON.parse(JSON.stringify(L.layoutReset(refusing))), JSON.parse(JSON.stringify(fresh)));
  return "the layout collapses, expands, maximizes and resizes, is kept and read back, and Reset clears it";
}

/** A style declaration's custom properties, as the page sets them. */
function styleOf(node) {
  node.style = {
    props: {},
    setProperty(k, v) { this.props[k] = v; },
    removeProperty(k) { delete this.props[k]; },
  };
  return node.style.props;
}

async function pageCases() {
  const take = (name) => {
    const found = new RegExp(`^function ${name}\\([\\s\\S]*?\\r?\\n\\}\\r?\\n`, "m").exec(app);
    assert.ok(found, `app.js defines ${name}`);
    return found[0];
  };
  const dollar = /^const \$ = .*$/m.exec(app);
  assert.ok(dollar, "app.js defines $");

  mount(index, "a", 'class="skip-link"');
  mount(index, "button", 'type="button" class="btn small" id="layout-reset"');
  mount(index, "div", 'class="layout"');
  const rootStyle = styleOf($(".layout"));
  const mainStyle = styleOf($("#main"));
  // The sizes the browser lays the page out at.
  const sizes = { layout: { width: 1600 }, main: { height: 800 }, "peers-pane": { width: 320 },
    "tasks-pane": { width: 400 }, composer: { height: 200 } };
  Element.prototype.getBoundingClientRect = function () {
    return sizes[this.id || (this.className === "layout" ? "layout" : "")] ?? { width: 0, height: 0 };
  };

  const toasts = [];
  const sandbox = load({
    document, Node, JSON, Number, Math, Array, Set, Object, String,
    toast: (text) => toasts.push(text),
    state: { peers: [{ id: "a" }, { id: "b" }], tasks: [{ status: "running" }, { status: "done" }] },
    ...vm.runInContext(`${dollar[0]}\n${take("el")}\n${take("icon")}\n({ $, el, icon })`, vm.createContext({ document, Node })),
  });
  const layout = () => JSON.parse(JSON.stringify(vm.runInContext("paneLayout", sandbox)));
  const kept = (store) => JSON.parse(store.getItem("proofkin-layout"));

  // What this browser kept comes back: the peers pane collapsed, the tasks pane's width, a
  // collapsed card and the message box's height.
  const store = storage({ "proofkin-layout": JSON.stringify({
    left: { collapsed: true }, right: { width: 500 }, cards: ["trust"], composer: { height: 300 },
  }) });
  sandbox.initLayout(store);
  const root = $(".layout");
  assert.equal(root.getAttribute("data-left"), "collapsed");
  assert.equal(root.getAttribute("data-right"), "open");
  assert.equal(root.getAttribute("data-tab"), "main");
  assert.equal(root.hasAttribute("data-maximized"), false);
  assert.equal(rootStyle["--right-w"], "500px");
  assert.equal(rootStyle["--left-w"], undefined);
  assert.ok($("#peers-pane").hasAttribute("data-collapsed"));
  assert.ok(!$("#tasks-pane").hasAttribute("data-collapsed"));
  assert.equal($("#peers-pane-toggle").getAttribute("aria-expanded"), "false");
  assert.equal($("#peers-pane-toggle").getAttribute("title"), "Expand the peers pane");
  assert.equal($("#main").getAttribute("data-composer"), "open");
  assert.equal(mainStyle["--composer-h"], "300px");
  assert.equal($("#composer-split").getAttribute("aria-valuenow"), "300");
  assert.equal($("#tasks-pane-resizer").getAttribute("aria-valuetext"), "500 pixels wide");
  assert.equal($("#peers-pane-counts").textContent, "2 online");
  assert.equal($("#tasks-pane-counts").textContent, "1 running");

  // Each card in a pane has a button that collapses it to its heading; its content (and only
  // the cards of the panes, not one nested in a card) moves into the body it controls.
  const cardToggles = document.querySelectorAll(".card-toggle");
  const cards = [...$("#peers-pane").children, ...$("#tasks-pane").children].filter((c) => c.matches("section"));
  assert.equal(cardToggles.length, cards.length);
  assert.ok(cards.length >= 15, `${cards.length} cards`);
  assert.equal($("#machine-invites").querySelector(".card-toggle"), null);
  const trust = $("#trust-card-toggle");
  assert.equal(trust.getAttribute("aria-expanded"), "false");
  assert.equal(trust.getAttribute("aria-labelledby"), "trust-h");
  assert.ok($("#trust-card-body").hidden);
  assert.ok($("#trust-card-body").contains($("#machine-invites")));
  const peers = $("#peers-card-toggle");
  assert.equal(peers.getAttribute("aria-expanded"), "true");
  assert.ok(!$("#peers-card-body").hidden);
  assert.ok($("#peers-card-body").contains($("#peer-list")));
  assert.equal(peers.closest(".card-head"), $("#peers-h").closest(".card-head"), "beside its heading");
  assert.ok($("#tasks-card-body").contains($("#task-list")));

  // Every control is a button that says what it controls and whether that's open, with a
  // name; the borders are separators a keyboard reaches, with their size.
  const buttons = [...document.querySelectorAll(".pane-head button"), $("#main-max"), $("#composer-toggle"), ...cardToggles];
  assert.equal(buttons.length, 6 + cardToggles.length);
  for (const b of buttons) {
    const what = b.id;
    assert.equal(b.localName, "button", what);
    assert.equal(b.getAttribute("type"), "button", what);
    assert.match(b.getAttribute("aria-expanded"), /^(true|false)$/, what);
    assert.ok(document.getElementById(b.getAttribute("aria-controls")), `${what} controls something on the page`);
    const label = b.getAttribute("aria-label") || b.textContent.trim()
      || document.getElementById(b.getAttribute("aria-labelledby") ?? "")?.textContent;
    assert.ok(label, `${what} has a name`);
  }
  for (const tab of document.querySelectorAll("#pane-tabs [role=tab]")) {
    assert.equal(tab.localName, "button");
    assert.ok(tab.textContent.trim());
    assert.ok(document.getElementById(tab.getAttribute("aria-controls")), tab.id);
    assert.match(tab.getAttribute("aria-selected"), /^(true|false)$/);
  }
  for (const id of ["peers-pane-resizer", "tasks-pane-resizer", "composer-split"]) {
    const split = $(`#${id}`);
    assert.equal(split.getAttribute("role"), "separator", id);
    assert.equal(split.getAttribute("tabindex"), "0", id);
    assert.ok(split.getAttribute("aria-label").startsWith("Resize the"), id);
    assert.ok(document.getElementById(split.getAttribute("aria-controls")), id);
    assert.ok(split.getAttribute("aria-valuemin") && split.getAttribute("aria-valuemax"), id);
  }

  // Expand the peers pane; then maximize the tasks pane, and collapse it (no longer maximized).
  await fire($("#peers-pane-toggle"), "click");
  assert.equal(root.getAttribute("data-left"), "open");
  assert.ok(!$("#peers-pane").hasAttribute("data-collapsed"));
  assert.equal($("#peers-pane-toggle").getAttribute("aria-expanded"), "true");
  assert.equal(kept(store).left.collapsed, false, "kept as it changes");
  await fire($("#tasks-pane-max"), "click");
  assert.equal(root.getAttribute("data-maximized"), "right");
  assert.equal($("#tasks-pane-max").getAttribute("aria-expanded"), "true");
  assert.equal($("#main-max").getAttribute("aria-expanded"), "false");
  assert.equal(kept(store).maximized, "right");
  await fire($("#main-max"), "click");
  assert.equal(root.getAttribute("data-maximized"), "main", "one pane at a time");
  assert.equal($("#tasks-pane-max").getAttribute("aria-expanded"), "false");
  await fire($("#main-max"), "click");
  assert.equal(root.hasAttribute("data-maximized"), false, "again: the panes share the page");
  await fire($("#tasks-pane-max"), "click");
  await fire($("#tasks-pane-toggle"), "click");
  assert.equal(root.getAttribute("data-right"), "collapsed");
  assert.equal(root.hasAttribute("data-maximized"), false);
  assert.deepEqual([kept(store).right.collapsed, kept(store).maximized], [true, null]);
  await fire($("#tasks-pane-toggle"), "click");

  // The borders: arrow keys (Shift for a bigger step), Home and End, within the room the
  // conversation leaves; the tasks pane's border grows it to the left.
  const left = $("#peers-pane-resizer");
  const key = (node, k, more = {}) => fire(node, "keydown", { key: k, ...more });
  const pressed = await key(left, "ArrowRight");
  assert.ok(pressed.defaultPrevented);
  assert.equal(layout().left.width, 336, "the width it had, and a step");
  assert.equal(rootStyle["--left-w"], "336px");
  assert.equal(left.getAttribute("aria-valuenow"), "336");
  assert.equal(kept(store).left.width, 336);
  await key(left, "ArrowLeft", { shiftKey: true });
  assert.equal(layout().left.width, 272);
  await key(left, "End");
  assert.equal(layout().left.width, 640, "its largest: there's room");
  sizes.layout.width = 1300;
  await key(left, "End");
  assert.equal(layout().left.width, 408, "no wider than the conversation leaves: 1300 - 32 - 360 - 500");
  await key(left, "Home");
  assert.equal(layout().left.width, 220);
  assert.equal((await key(left, "a")).defaultPrevented, false, "other keys do what they do");
  await key($("#tasks-pane-resizer"), "ArrowLeft");
  assert.equal(layout().right.width, 516);
  assert.equal(rootStyle["--right-w"], "516px");

  // The border between the feed and the message box: up makes the message box taller, and a
  // drag follows the pointer, kept once it's let go.
  const split = $("#composer-split");
  await key(split, "ArrowUp");
  assert.equal(layout().composer.height, 316);
  assert.equal(mainStyle["--composer-h"], "316px");
  await fire(split, "pointerdown", { button: 0, clientY: 500, pointerId: 1 });
  assert.equal(document.activeElement, split);
  assert.equal(split.getAttribute("data-dragging"), "true");
  await fire(split, "pointermove", { clientY: 400 });
  assert.equal(layout().composer.height, 416);
  assert.equal(kept(store).composer.height, 316, "not kept while dragging");
  await fire(split, "pointermove", { clientY: -900 });
  assert.equal(layout().composer.height, 640, "the feed keeps its room: 800 - 160");
  await fire(split, "pointerup", {});
  assert.equal(kept(store).composer.height, 640);
  assert.equal(split.hasAttribute("data-dragging"), false);
  await fire(split, "pointermove", { clientY: 0 });
  assert.equal(layout().composer.height, 640, "the drag ended");

  // Cards and the message box collapse and open.
  await fire(trust, "click");
  assert.equal(trust.getAttribute("aria-expanded"), "true");
  assert.ok(!$("#trust-card-body").hidden);
  await fire(peers, "click");
  assert.equal(peers.getAttribute("aria-expanded"), "false");
  assert.ok($("#peers-card-body").hidden);
  assert.deepEqual(kept(store).cards, ["peers"]);
  await fire($("#composer-toggle"), "click");
  assert.equal($("#main").getAttribute("data-composer"), "collapsed");
  assert.equal($("#composer-toggle").getAttribute("aria-expanded"), "false");
  assert.equal(kept(store).composer.collapsed, true);

  // The tabs of narrow screens: a click, arrow keys and Home and End move between them.
  await fire($("#tasks-pane-tab"), "click");
  assert.equal(root.getAttribute("data-tab"), "right");
  assert.equal($("#tasks-pane-tab").getAttribute("aria-selected"), "true");
  assert.equal($("#tasks-pane-tab").getAttribute("tabindex"), "0");
  assert.equal($("#main-tab").getAttribute("aria-selected"), "false");
  assert.equal($("#main-tab").getAttribute("tabindex"), "-1");
  await key($("#tasks-pane-tab"), "ArrowRight");
  assert.equal(root.getAttribute("data-tab"), "left");
  assert.equal(document.activeElement, $("#peers-pane-tab"));
  await key($("#peers-pane-tab"), "ArrowRight");
  assert.equal(root.getAttribute("data-tab"), "main", "round to the first");
  await key($("#main-tab"), "End");
  assert.equal(kept(store).tab, "left");

  // Skip to message box shows it, in the conversation's tab, with no other pane filling the page.
  await fire($("#peers-pane-max"), "click");
  await fire($(".skip-link"), "click");
  assert.deepEqual([layout().composer.collapsed, layout().tab, layout().maximized], [false, "main", null]);
  await fire($("#composer-toggle"), "click");
  await fire($("#peers-pane-max"), "click");

  // Reset layout: the kept layout is gone and every pane, card and the message box are back.
  await fire($("#layout-reset"), "click");
  assert.equal(store.getItem("proofkin-layout"), null);
  assert.deepEqual(layout(), JSON.parse(JSON.stringify(sandbox.layoutDefault())));
  assert.equal(root.getAttribute("data-left"), "open");
  assert.equal(root.getAttribute("data-right"), "open");
  assert.equal(root.hasAttribute("data-maximized"), false);
  assert.equal(root.getAttribute("data-tab"), "main");
  assert.deepEqual(rootStyle, {});
  assert.deepEqual(mainStyle, {});
  assert.equal($("#main").getAttribute("data-composer"), "open");
  assert.equal($("#main").hasAttribute("data-composer-size"), false);
  assert.ok(cardToggles.every((t) => t.getAttribute("aria-expanded") === "true"));
  assert.ok(!$("#peers-card-body").hidden);
  assert.equal(toasts.length, 1);
  assert.match(toasts[0], /^Layout reset/);
  return "the layout's buttons, borders and tabs change, show and keep the layout, and Reset layout clears it";
}

const cases = { state: stateCases, page: pageCases };
const which = process.argv[2];
assert.ok(cases[which], `run with one of: ${Object.keys(cases).join(", ")}`);
Promise.resolve(cases[which]()).then((what) => console.log(`ok: ${what}`), (e) => {
  console.error(e);
  process.exit(1);
});
