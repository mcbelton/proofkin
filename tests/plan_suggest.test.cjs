// Cases for the suggestions as a plan is typed (ui/plan-suggest.js), in three sections that
// tests/ui.rs runs with node, one test each (all of them without an argument):
// - choices: after @ the peers (online first), their folders, @workiq and @me, after # the
//   squads, each with whether it is online, only those the step's kind takes, narrowed by
//   what is typed; the list takes other kinds of suggestions from the page too;
// - keys: the list opens as a target is typed, follows the ARIA combobox pattern, Up and
//   Down move, Enter or Tab inserts with the browser's editing (undo takes it back) and
//   does nothing else, Esc closes it (not the dialog), an IME's keys are left alone;
// - page: the page loads it after the tokenizer, gives it its peers, folders and squads,
//   in both plan text boxes, its colors meet WCAG AA, and without it the box is plain.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const PLAN_TEXT = read("plan-text.js");
const PLAN_SUGGEST = read("plan-suggest.js");
const MODELS = read("models.js");

// ---------- a fake page: what plan-suggest.js uses of the DOM ----------
// A monospace layout: each character 8px wide, each line 20px high, no wrapping.
const [CHAR, LINE] = [8, 20];

class Text {
  constructor(data) {
    this.data = String(data);
    this.parentNode = null;
  }
  get textContent() {
    return this.data;
  }
}

class Element {
  constructor(tag) {
    this.localName = tag;
    this.parentNode = null;
    this.childNodes = [];
    this.attrs = new Map();
    this.listeners = [];
    this.style = {};
    this.hidden = false;
    this.className = "";
    this.id = "";
  }
  get classList() {
    const names = () => this.className.split(/\s+/).filter(Boolean);
    const set = (list) => { this.className = [...new Set(list)].join(" "); };
    return {
      add: (...c) => set([...names(), ...c]),
      remove: (...c) => set(names().filter((n) => !c.includes(n))),
      contains: (c) => names().includes(c),
      toggle: (c, on) => ((on ?? !names().includes(c)) ? set([...names(), c]) : set(names().filter((n) => n !== c))),
    };
  }
  setAttribute(k, v) { this.attrs.set(k, String(v)); }
  getAttribute(k) { return this.attrs.has(k) ? this.attrs.get(k) : null; }
  removeAttribute(k) { this.attrs.delete(k); }
  get textContent() { return this.childNodes.map((n) => n.textContent).join(""); }
  set textContent(v) { this.replaceChildren(new Text(v)); }
  append(...nodes) {
    for (const n of nodes) n.parentNode = this;
    this.childNodes.push(...nodes);
  }
  replaceChildren(...nodes) {
    this.childNodes = [];
    this.append(...nodes);
  }
  addEventListener(type, f, capture = false) { this.listeners.push({ type, f, capture: Boolean(capture) }); }
  dispatchEvent(e) { return dispatch(this, e); }
  // The mirror's marker sits where its text before it ends.
  get offsetTop() {
    const before = this.parentNode?.className === "ps-mirror" ? this.parentNode.childNodes[0].textContent : null;
    return before == null ? 0 : (before.split("\n").length - 1) * LINE;
  }
  get offsetLeft() {
    const before = this.parentNode?.className === "ps-mirror" ? this.parentNode.childNodes[0].textContent : null;
    return before == null ? 0 : before.split("\n").at(-1).length * CHAR;
  }
  get offsetWidth() { return this.localName === "ul" ? 300 : 0; }
  get offsetHeight() { return this.localName === "ul" ? 24 * this.childNodes.length : 0; }
  get options() { return this.childNodes.filter((n) => n instanceof Element); }
}

/// Dispatches `e` as a browser does: capture from the top, the target, bubbling up;
/// stopPropagation ends it.
function dispatch(target, e) {
  const event = Object.assign(e, {
    target,
    defaultPrevented: false,
    stopped: false,
    preventDefault() { this.defaultPrevented = true; },
    stopPropagation() { this.stopped = true; },
  });
  const path = [];
  for (let n = target.parentNode; n; n = n.parentNode) path.unshift(n);
  const run = (node, phase) => {
    for (const l of node.listeners) {
      if (event.stopped) return;
      if (l.type === event.type && (phase === "target" || l.capture === (phase === "capture"))) l.f.call(node, event);
    }
  };
  for (const n of path) if (!event.stopped) run(n, "capture");
  if (!event.stopped) run(target, "target");
  for (const n of [...path].reverse()) if (!event.stopped) run(n, "bubble");
  return !event.defaultPrevented;
}

// A text box: its text, its selection and the browser's editing.
class TextArea extends Element {
  constructor(id, document) {
    super("textarea");
    this.id = id;
    this.document = document;
    this.value = "";
    this.selectionStart = 0;
    this.selectionEnd = 0;
    this.scrollTop = 0;
    this.scrollLeft = 0;
  }
  get offsetTop() { return 40; }
  get offsetLeft() { return 10; }
  get offsetWidth() { return 600; }
  get offsetHeight() { return 160; }
  get clientWidth() { return 598; }
  getBoundingClientRect() { return { top: 100, left: 10, bottom: 260, right: 610 }; }
  focus() {
    if (this.document.activeElement === this) return;
    this.document.activeElement = this;
    dispatch(this, { type: "focus" });
  }
  setSelectionRange(a, b) { [this.selectionStart, this.selectionEnd] = [a, b]; }
  setRangeText(text, from, to, mode) {
    this.value = this.value.slice(0, from) + text + this.value.slice(to);
    if (mode === "end") this.setSelectionRange(from + text.length, from + text.length);
  }
}

/// A page with a plan text box in a dialog, with plan-text.js and plan-suggest.js loaded
/// (and models.js for squadTargets). `editing: false` is a browser without execCommand.
function page({ editing = true, planText = true } = {}) {
  const warned = [];
  const undo = [];
  const document = {
    activeElement: null,
    createElement: (tag) => new Element(tag),
    createTextNode: (data) => new Text(data),
  };
  if (editing) {
    // The browser's own editing: what it types, its undo can take back.
    document.execCommand = (command, ui, text) => {
      const box = document.activeElement;
      if (command !== "insertText" || !(box instanceof TextArea)) return false;
      undo.push({ value: box.value, at: [box.selectionStart, box.selectionEnd] });
      box.setRangeText(text, box.selectionStart, box.selectionEnd, "end");
      dispatch(box, { type: "input", inputType: "insertText", isComposing: false });
      return true;
    };
  }
  const context = vm.createContext({
    document,
    console: { warn: (...args) => warned.push(args.join(" ")) },
    getComputedStyle: () => ({ lineHeight: `${LINE}px`, fontSize: "13px", paddingRight: "12px", borderLeftWidth: "1px", borderRightWidth: "1px" }),
    Event: class {
      constructor(type, init = {}) { Object.assign(this, { type, ...init }); }
    },
    innerHeight: 800,
  });
  if (planText) vm.runInContext(PLAN_TEXT, context);
  vm.runInContext(MODELS, context);
  const suggest = vm.runInContext(`${PLAN_SUGGEST}\n;planSuggest`, context);
  const squadTargets = vm.runInContext("squadTargets", context);
  const dialog = new Element("dialog");
  const row = new Element("div");
  dialog.append(row);
  const input = new TextArea("plan-editor-text", document);
  row.append(input);
  // What the page's own handlers would do: Enter runs, Escape closes the dialog, Tab moves on.
  const did = [];
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") did.push("run");
    if (e.key === "Tab") did.push("next field");
  });
  dialog.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !e.defaultPrevented) did.push("dialog closed");
  });
  const key = (k, more = {}) => {
    const e = { type: "keydown", key: k, ...more };
    dispatch(input, e);
    if (!e.defaultPrevented) did.push(`default ${k}`);
    dispatch(input, { type: "keyup", key: k, ...more });
    return e;
  };
  /// Types `s` at the caret as a person does: the text, then an input event.
  const type = (s) => {
    input.focus();
    const at = input.selectionStart;
    input.value = input.value.slice(0, at) + s + input.value.slice(input.selectionEnd);
    input.setSelectionRange(at + s.length, at + s.length);
    dispatch(input, { type: "input", inputType: "insertText", isComposing: false });
  };
  const undoLast = () => {
    const last = undo.pop();
    input.value = last.value;
    input.setSelectionRange(...last.at);
  };
  return { suggest, squadTargets, document, dialog, row, input, did, key, type, undoLast, warned };
}

const KNOWN = {
  peers: [
    { name: "belton-devbox", capabilities: ["copilot"], shares: [
      { name: "data", access: "full" },
      { name: "proofkin", access: "full", repo: "mcbelton/proofkin" },
    ] },
    { name: "carol", capabilities: ["claude"], availability: { standby: true, pause: "at_your_request" }, shares: [{ name: "site", access: "read-only" }] },
  ],
  trusted: [{ name: "belton-devbox" }, { name: "alice" }, { name: "carol" }],
  squads: [
    { name: "any", built_in: true, members: [{ name: "belton-devbox", online: true }, { name: "alice", online: false }, { name: "carol", online: false }] },
    { name: "dev", members: [{ name: "alice", online: false }] },
  ],
};
const notice = (a) => (a?.standby ? "offline at your request" : null);

function choicesCases() {
  const { suggest, squadTargets } = page();
  const helpers = { squadTargets, notice, folderLabel: (s) => `${s.name} (${s.access}${s.repo ? `, ${s.repo}` : ""})` };
  const all = suggest.targetChoices(KNOWN, helpers);
  const shown = (list) => Array.from(list, (c) => `${c.value} | ${c.detail}`);
  // Peers online first, each with the folders it shares with you (not its data folder),
  // then those offline; @workiq and @me; the squads, #any also in each folder.
  assert.deepEqual(shown(all), [
    "@belton-devbox | online",
    "@belton-devbox:proofkin | online · folder proofkin (full, mcbelton/proofkin)",
    "@carol | offline at your request",
    "@carol:site | offline at your request · folder site (read-only)",
    "@alice | offline: its folders show when it connects",
    "@workiq | Microsoft 365 (Work IQ): its answer is context, never proof",
    "@me | you, in this UI: your sign-off",
    "#any | 1/3 online · any peer on your allowlist, in its data folder",
    "#any:proofkin | 1/3 online · any peer on your allowlist that shares proofkin",
    "#any:site | 1/3 online · any peer on your allowlist that shares site",
    "#dev | 0/1 online · any online member",
  ]);
  assert.deepEqual(Array.from(all, (c) => c.online), [true, true, false, false, false, null, null, true, true, true, false]);
  assert.deepEqual(shown(suggest.targetChoices({ peers: null, trusted: undefined, squads: null })).slice(-2), [
    "@workiq | Microsoft 365 (Work IQ): its answer is context, never proof",
    "@me | you, in this UI: your sign-off",
  ], "nothing known yet: @workiq and @me");

  const sources = { target: () => all };
  // typingAt (plan-text.js) says what is typed; the list takes what fits.
  const ctx = vm.createContext({});
  vm.runInContext(PLAN_TEXT, ctx);
  const typingAt = (text, pos = text.length) => vm.runInContext("planText", ctx).typingAt(text, pos);
  const values = (text, pos) => {
    const t = typingAt(text, pos);
    return Array.from(suggest.choices(t, sources, t && text.slice(t.from, t.to)), (c) => c.value);
  };
  // After @ in a task: the peers and their folders, and @workiq; @me only signs off.
  assert.deepEqual(values("fix @"), ["@belton-devbox", "@belton-devbox:proofkin", "@carol", "@carol:site", "@alice", "@workiq"]);
  // After # where a target goes: the squads.
  assert.deepEqual(values("fix #"), ["#any", "#any:proofkin", "#any:site", "#dev"]);
  assert.deepEqual(values("fix after a,b #a"), ["#any", "#any:proofkin", "#any:site"]);
  // What is typed narrows them, case aside: those that start with it, then those with it inside.
  assert.deepEqual(values("fix @BEL"), ["@belton-devbox", "@belton-devbox:proofkin"]);
  assert.deepEqual(values("fix @belton-devbox:"), ["@belton-devbox:proofkin"]);
  assert.deepEqual(values("fix @proof"), ["@belton-devbox:proofkin"]);
  assert.deepEqual(values("fix @zz"), []);
  // Each kind of step, who it takes (src/plan.rs).
  assert.deepEqual(values("ok after fix approve @"), ["@belton-devbox", "@carol", "@alice", "@me"]);
  assert.deepEqual(values("ok approve #"), [], "a sign-off is a person's, not a squad's");
  assert.deepEqual(values("open pr @"), ["@belton-devbox:proofkin", "@carol:site"]);
  assert.deepEqual(values("open pr #"), ["#any:proofkin", "#any:site"]);
  assert.deepEqual(values("lead team #"), ["#any", "#any:proofkin", "#any:site", "#dev"]);
  assert.deepEqual(values("up online @"), ["@belton-devbox", "@carol", "@alice"]);
  assert.deepEqual(values("down offline @ca"), ["@carol"]);
  // Already typed in full, the one choice isn't offered again; with others, it is.
  assert.deepEqual(values("fix @alice Do it", "fix @alice".length), []);
  assert.deepEqual(values("fix @belton-devbox", "fix @belton-devbox".length), ["@belton-devbox", "@belton-devbox:proofkin"]);
  // Only where a target goes: not in what to do, not a step's name, not in an option.
  for (const text of ["fix @alice Ask @", "@", "fix @alice verify=@", "claim: C-1 @"]) assert.deepEqual(values(text), [], text);
  // Other kinds of suggestions plug in by what typingAt says is typed.
  const more = {
    ...sources,
    step: () => [{ value: "fix", detail: "a step" }, { value: "review", detail: "a step" }],
    value: (typing) => (typing.option === "verify" ? [{ value: "test" }, { value: "clippy" }] : []),
  };
  assert.deepEqual(Array.from(suggest.choices(typingAt("ok after re"), more), (c) => c.value), ["review"]);
  assert.deepEqual(Array.from(suggest.choices(typingAt("a @x verify=c"), more), (c) => c.value), ["clippy"]);
  assert.deepEqual(Array.from(suggest.choices(typingAt("a @x issue=#1"), more), (c) => c.value), [], "nothing for what the page gives nothing");
  // At most MAX show.
  const many = { target: () => Array.from({ length: 80 }, (_, i) => ({ value: `@p${i}`, type: "peer" })) };
  assert.equal(suggest.choices(typingAt("fix @p"), many).length, suggest.MAX);
  return "choices";
}

function keysCases() {
  const { suggest, squadTargets, document, row, input, did, key, type, undoLast } = page();
  const all = suggest.targetChoices(KNOWN, { notice, squadTargets });
  suggest.on(input, true, { target: () => all });
  const [, list, status] = row.childNodes;
  assert.equal(list.localName, "ul");
  assert.equal(list.getAttribute("role"), "listbox");
  assert.ok(row.classList.contains("ps-host"));
  // The box is the combobox, its list collapsed.
  assert.equal(input.getAttribute("role"), "combobox");
  assert.equal(input.getAttribute("aria-autocomplete"), "list");
  assert.equal(input.getAttribute("aria-controls"), "plan-editor-text-suggestions");
  assert.equal(input.getAttribute("aria-expanded"), "false");
  assert.equal(list.hidden, true);

  // Typing a target opens the list: each choice an option, the first one active.
  input.value = "claim: C-1 Works\n";
  input.setSelectionRange(input.value.length, input.value.length);
  type("fix @");
  assert.equal(list.hidden, false);
  assert.equal(input.getAttribute("aria-expanded"), "true");
  const labels = () => list.options.map((o) => o.textContent);
  assert.deepEqual(labels(), [
    "@belton-devbox online",
    "@belton-devbox:proofkin online · folder proofkin",
    "@carol offline at your request",
    "@carol:site offline at your request · folder site",
    "@alice offline: its folders show when it connects",
    "@workiq Microsoft 365 (Work IQ): its answer is context, never proof",
  ], "each says whether it is online, in words");
  const active = () => list.options.findIndex((o) => o.getAttribute("aria-selected") === "true");
  assert.equal(active(), 0);
  assert.ok(list.options.every((o, i) => o.getAttribute("role") === "option" && o.id === `plan-editor-text-suggestions-${i}`));
  assert.equal(input.getAttribute("aria-activedescendant"), "plan-editor-text-suggestions-0");
  assert.ok(list.options[0].classList.contains("active"));
  assert.equal(status.getAttribute("role"), "status");
  assert.equal(status.textContent, "6 suggestions for who runs the step: Up and Down to choose, Enter or Tab to insert, Esc to close.");
  // Under the line being typed, where its @ is.
  assert.deepEqual([list.style.top, list.style.left], [`${40 + 2 * LINE}px`, `${10 + 4 * CHAR}px`]);

  // Up and Down move (around the ends), the box keeps its caret.
  key("ArrowDown");
  key("ArrowDown");
  assert.equal(active(), 2);
  assert.equal(input.getAttribute("aria-activedescendant"), "plan-editor-text-suggestions-2");
  key("ArrowUp");
  key("ArrowUp");
  key("ArrowUp");
  assert.equal(active(), 5, "Up from the first goes to the last");
  key("ArrowDown");
  assert.equal(active(), 0);
  assert.deepEqual(did, [], "the arrows only moved in the list");
  // More typing narrows it, keeping the active choice while it is still there.
  key("ArrowDown");
  type("b");
  assert.deepEqual(labels().map((l) => l.split(" ")[0]), ["@belton-devbox", "@belton-devbox:proofkin"]);
  assert.equal(active(), 1);
  // Enter inserts the active one (and a space for the options), and does nothing else.
  key("Enter");
  assert.equal(input.value, "claim: C-1 Works\nfix @belton-devbox:proofkin ");
  assert.equal(input.selectionStart, input.value.length);
  assert.equal(list.hidden, true);
  assert.equal(input.getAttribute("aria-expanded"), "false");
  assert.equal(input.getAttribute("aria-activedescendant"), null);
  assert.deepEqual(did, [], "Enter didn't run the plan or start a line");
  // The box's undo takes it back: it was typed with the browser's own editing.
  undoLast();
  assert.equal(input.value, "claim: C-1 Works\nfix @b");
  // Closed, Enter is the box's again.
  key("Enter");
  assert.deepEqual(did, ["run", "default Enter"]);
  did.length = 0;

  // Tab inserts too, and keeps the focus; in place of the whole word at the caret; with
  // a space after it already, the caret goes past it.
  input.value = "fix @c verify=test Do it";
  input.setSelectionRange(6, 6);
  type("a");
  assert.deepEqual(labels().map((l) => l.split(" ")[0]), ["@carol", "@carol:site"]);
  key("Tab");
  assert.equal(input.value, "fix @carol verify=test Do it");
  assert.equal(input.selectionStart, "fix @carol ".length);
  assert.deepEqual(did, [], "Tab didn't move the focus");
  assert.equal(document.activeElement, input);
  // Shift+Tab leaves the list to move on as usual.
  input.value = "fix @";
  input.setSelectionRange(5, 5);
  type("w");
  assert.equal(list.hidden, false);
  key("Tab", { shiftKey: true });
  assert.deepEqual(did, ["next field", "default Tab"]);
  did.length = 0;

  // Esc closes the list, not the dialog; closed, it closes the dialog.
  input.value = "a after b #";
  input.setSelectionRange(input.value.length, input.value.length);
  type("d");
  assert.deepEqual(labels(), ["#dev 0/1 online · any online member"]);
  key("Escape");
  assert.equal(list.hidden, true);
  assert.deepEqual(did, []);
  key("Escape");
  assert.deepEqual(did, ["dialog closed", "default Escape"]);
  did.length = 0;
  // It opens again with the next typing.
  type("e");
  assert.equal(list.hidden, false);

  // A click picks a choice; the box keeps the focus.
  input.value = "fix @";
  input.setSelectionRange(5, 5);
  type("a");
  const option = list.options.find((o) => o.textContent.startsWith("@alice"));
  const down = { type: "mousedown" };
  dispatch(option, down);
  assert.ok(down.defaultPrevented, "pressing it leaves the focus in the box");
  dispatch(option, { type: "click" });
  assert.equal(input.value, "fix @alice ");

  // While an IME composes, its keys are its own.
  input.value = "fix @";
  input.setSelectionRange(5, 5);
  type("b");
  for (const k of ["ArrowDown", "Enter", "Tab", "Escape"]) {
    const e = key(k, { isComposing: true });
    assert.equal(e.defaultPrevented, false, `${k} while composing`);
  }
  assert.equal(input.value, "fix @b");
  key("Enter", { keyCode: 229 });
  assert.equal(input.value, "fix @b");
  dispatch(input, { type: "input", isComposing: true });
  assert.equal(list.hidden, false);
  did.length = 0;

  // The caret leaving the target closes it; so does leaving the box.
  input.setSelectionRange(1, 1);
  key("ArrowLeft");
  assert.equal(list.hidden, true);
  assert.deepEqual(did, ["default ArrowLeft"], "Left and Right move the caret as ever");
  did.length = 0;
  input.setSelectionRange(6, 6);
  type("e");
  assert.equal(list.hidden, false);
  dispatch(input, { type: "blur" });
  assert.equal(list.hidden, true);
  // Typing elsewhere, it doesn't open.
  input.value = "fix @alice Ask ";
  input.setSelectionRange(input.value.length, input.value.length);
  type("@");
  assert.equal(list.hidden, true);

  // Off (the composer outside Plan mode): no list, no combobox, keys are the box's.
  type("x");
  suggest.on(input, false);
  assert.equal(input.getAttribute("role"), null);
  assert.equal(input.getAttribute("aria-expanded"), null);
  input.value = "fix @";
  input.setSelectionRange(5, 5);
  type("a");
  assert.equal(list.hidden, true);
  key("Enter");
  assert.deepEqual(did, ["run", "default Enter"]);
  suggest.on(input, true);
  assert.equal(input.getAttribute("role"), "combobox");
  assert.equal(row.childNodes.filter((n) => n.localName === "ul").length, 1, "turned on again, it keeps its one list");

  // Without the browser's editing, the choice is typed in all the same.
  {
    const p = page({ editing: false });
    const inputs = [];
    p.suggest.on(p.input, true, { target: () => all });
    p.input.addEventListener("input", () => inputs.push(p.input.value));
    p.type("fix @wo");
    p.key("Enter");
    assert.equal(p.input.value, "fix @workiq ");
    assert.equal(inputs.at(-1), "fix @workiq ", "the page hears of the change");
  }
  // Placed under the box when it can't find the line.
  {
    const p = page();
    p.suggest.on(p.input, true, { target: () => all });
    Object.defineProperty(p.input, "scrollTop", { get: () => Number.NaN });
    p.type("fix @");
    const [, l] = p.row.childNodes;
    assert.equal(l.style.top, "200px");
  }
  // Near the window's bottom, above the line.
  {
    const p = page();
    p.suggest.on(p.input, true, { target: () => all });
    p.input.getBoundingClientRect = () => ({ top: 700, left: 10, bottom: 860, right: 610 });
    p.type("fix @");
    const [, l] = p.row.childNodes;
    assert.equal(l.style.top, `${40 - 6 * 24}px`);
  }
  // A directory answer joins the same combobox without moving its active peer.
  {
    const p = page();
    const peers = [{ type: "peer", value: "@anabel", online: true, status: "online" }];
    const picks = [];
    let answer;
    p.suggest.on(p.input, true, { mention: () => p.suggest.messageChoices(peers, [], { me: "ana-bot" }) }, {
      prose: true, people: {
        allowed: () => true, pick: (person) => picks.push(person.value),
        search(query, current, show) {
          assert.equal(query, "Ana");
          answer = () => show([
            { name: "@Ana #<Ruiz>", title: "<Director>", address: "ana@contoso.com" },
            { name: "[Ana](https://example.org)", address: "a@contoso.com" },
            { name: "Ana", title: "\u202eDirector", address: "b@contoso.com" },
            { name: "Ana", address: "[a](https://example.org)@contoso.com" },
          ]);
        },
      },
    });
    p.type("Meet @Ana");
    const list = p.row.childNodes.find((node) => node.localName === "ul");
    assert.deepEqual(list.options.map((o) => o.textContent), ["@anabel online", "@ana-bot this agent"]);
    p.key("ArrowDown");
    answer();
    assert.deepEqual(list.options.map((group) => group.getAttribute("aria-label")), ["Peers and agents", "People"]);
    assert.equal(list.options[1].options[1].textContent, "Ana Ruiz <Director> · ana@contoso.com");
    assert.equal(list.options[0].options[2].getAttribute("aria-selected"), "true");
    p.key("ArrowDown");
    assert.equal(p.input.getAttribute("aria-activedescendant"), list.options[1].options[1].id);
    p.key("Tab");
    assert.equal(p.input.value, "Meet Ana Ruiz <ana@contoso.com> ");
    assert.deepEqual(picks, ["Ana Ruiz <ana@contoso.com>"]);
    assert.equal(list.textContent, "");
    p.undoLast();
    assert.equal(p.input.value, "Meet @Ana");
  }
  return "keys";
}

// typingAt, in a context of its own; "|" marks the caret (else it is at the end).
const tokenizer = (() => {
  const ctx = vm.createContext({});
  vm.runInContext(PLAN_TEXT, ctx);
  return vm.runInContext("planText", ctx);
})();
const typingIn = (withCaret) => {
  const pos = withCaret.includes("|") ? withCaret.indexOf("|") : withCaret.length;
  const text = withCaret.replace("|", "");
  return { text, typing: tokenizer.typingAt(text, pos) };
};

// What the page knows of the plans in Tasks: a tracked plan (its run saved, with its title)
// with a step, a sign-off and a pull request step, each with its issue, and an older one
// tracked in another repository.
const TASKS = [
  { id: 1, plan: 7, step: "old", run: "r-old", title: "Write the old notes", target: "@bob",
    issue: { number: 3, url: "https://github.com/acme/docs/issues/3" }, plan_issue: { number: 2, url: "https://github.com/acme/docs/issues/2" } },
  { id: 2, plan: 9, step: "fix", run: "r-9", prompt: "Fix the parser\nfor good", target: "@bob:app",
    issue: { number: 41, url: "https://github.com/acme/app/issues/41" }, plan_issue: { number: 40, url: "https://github.com/acme/app/issues/40" } },
  { id: 3, plan: 9, step: "ok", run: "r-9", approval: true, prompt: "Is the fix right?", target: "you",
    issue: { number: 42, url: "https://github.com/acme/app/issues/42" }, plan_issue: { number: 40, url: "https://github.com/acme/app/issues/40" } },
  { id: 4, plan: 9, step: "ship", run: "r-9", pull_request: true, prompt: "", target: "@bob:app",
    issue: { number: 43, url: "https://github.com/acme/app/issues/43" }, plan_issue: { number: 40, url: "https://github.com/acme/app/issues/40" } },
  { id: 5, prompt: "A task of its own", target: "@bob" },
];
const RUNS = [{ id: "r-9", title: "The parser handles every plan" }];

function issuesCases() {
  const { suggest, input, row, key, type, undoLast } = page();
  // What the page knows, GitHub's title for an issue Track on GitHub looked up.
  const titles = new Map([["https://github.com/acme/app/issues/41", { title: "Parser crash on empty plans", open: false }]]);
  const all = suggest.issueChoices({ tasks: TASKS, runs: RUNS }, { repo: "acme/app", titles });
  const shown = (list) => Array.from(list, (c) => `${c.value} | ${c.detail}`);
  // The newest plan first, its issue then its steps'; each once; titled as the tracker
  // titles it (the run's title, the step's text, "Sign-off: …", "Pull request"), or as
  // GitHub said; #N in the plan's repository, owner/repo#N in another.
  assert.deepEqual(shown(all), [
    "#40 | The parser handles every plan · the plan's issue: steps fix, ok, ship",
    "#41 | Parser crash on empty plans · step fix's issue · closed",
    "#42 | Sign-off: Is the fix right? · step ok's issue",
    "#43 | Pull request · step ship's issue",
    "acme/docs#2 | the plan's issue: steps old · in acme/docs",
    "acme/docs#3 | Write the old notes · step old's issue · in acme/docs",
  ]);
  assert.deepEqual(Array.from(suggest.issueChoices({ tasks: TASKS.slice(1), runs: [] }, { repo: null }), (c) => c.value),
    ["acme/app#40", "acme/app#41", "acme/app#42", "acme/app#43"], "no repository for the plan: each in full");
  assert.deepEqual(Array.from(suggest.issueChoices({})), [], "no tasks yet: none");

  const sources = { issue: () => all };
  const values = (withCaret) => {
    const { text, typing } = typingIn(withCaret);
    return Array.from(suggest.choices(typing, sources, typing && text.slice(typing.from, typing.to), text), (c) => c.value);
  };
  // After # in issue= and track:, narrowed by the number, its repository or (in issue=)
  // words of its title.
  assert.deepEqual(values("a @x issue="), ["#40", "#41", "#42", "#43", "acme/docs#2", "acme/docs#3"]);
  assert.deepEqual(values("a @x issue=#4"), ["#40", "#41", "#42", "#43"]);
  assert.deepEqual(values("a @x issue=#3"), ["acme/docs#3"], "#N finds an issue of another repository too");
  assert.deepEqual(values("a @x issue=acme/d"), ["acme/docs#2", "acme/docs#3"]);
  assert.deepEqual(values("a @x issue=#crash"), ["#41"], "words of its title");
  assert.deepEqual(values("a @x issue=#sign"), ["#42"]);
  assert.deepEqual(values("track: #"), ["#40", "#41", "#42", "#43", "acme/docs#2", "acme/docs#3"]);
  assert.deepEqual(values("track: #42"), [], "typed in full");
  assert.deepEqual(values("track: Fix the parser"), [], "a new issue's title isn't an issue");
  // Only there: not after # in a step's text.
  assert.deepEqual(values("a @x Fix #4"), []);

  // Inserted with the keyboard: after issue= with a space for what follows, after track:
  // as it is (it ends the line); undo takes it back.
  suggest.on(input, true, sources);
  const [, list, status] = row.childNodes;
  type("fix @bob:app issue=#4");
  assert.equal(list.hidden, false);
  assert.equal(status.textContent, "4 suggestions for the issue: Up and Down to choose, Enter or Tab to insert, Esc to close.");
  assert.deepEqual(list.options.map((o) => o.textContent), [
    "#40 The parser handles every plan · the plan's issue: steps fix, ok, ship",
    "#41 Parser crash on empty plans · step fix's issue · closed",
    "#42 Sign-off: Is the fix right? · step ok's issue",
    "#43 Pull request · step ship's issue",
  ], "each with its title");
  key("ArrowDown");
  key("Enter");
  assert.equal(input.value, "fix @bob:app issue=#41 ");
  undoLast();
  assert.equal(input.value, "fix @bob:app issue=#4");
  input.value = "";
  input.setSelectionRange(0, 0);
  type("track: #");
  key("ArrowUp");
  key("Tab");
  assert.equal(input.value, "track: acme/docs#3");
  assert.equal(input.selectionStart, input.value.length);
  return "issues";
}

function valuesCases() {
  const { suggest, input, row, key, type, undoLast } = page();
  const KNOWN_VALUES = { skills: [{ name: "adr", description: "Writes architecture decision records" }, { name: "api", description: "" }, { name: "docs" }] };
  // The folder a step runs in, as the plan builder finds it, and the peers that run it.
  const folders = {
    "@bob:app": { name: "app", checks: ["test", "clippy", "fmt"], mcp: ["github", "jira"], about: { github: "Issues and pull requests" } },
    "#qa:app": { name: "app", checks: ["test"], mcp: [] },
  };
  const bob = {
    name: "bob",
    models: { copilot: { allowed: ["gpt-5.5", "claude-opus-5.5"], default: "gpt-5.5", efforts: ["low", "medium", "high"], effort: "medium" } },
    offers: { copilot: [
      { id: "gpt-5.5", name: "GPT-5.5", vendor: "OpenAI", efforts: ["low", "medium", "high", "xhigh"] },
      { id: "claude-opus-5.5", name: "Claude Opus 5.5", vendor: "Anthropic", efforts: ["high"] },
    ], claude: [] },
  };
  const asked = [];
  const helpers = {
    folder: (target) => folders[target] ?? null,
    agents: (target, provider) => {
      asked.push(`${target} ${provider}`);
      return target.startsWith("@bob") && provider === "copilot" ? [bob] : [];
    },
  };
  const values = (withCaret) => {
    const { text, typing } = typingIn(withCaret);
    const sources = { value: (t, txt) => suggest.valueChoices(t, txt, KNOWN_VALUES, helpers) };
    return Array.from(suggest.choices(typing, sources, typing && text.slice(typing.from, typing.to), text), (c) => `${c.value} | ${c.detail}`);
  };
  const ids = (withCaret) => values(withCaret).map((v) => v.split(" | ")[0]);
  // verify=: the checks of the step's folder (a peer's or a squad's), without those listed.
  assert.deepEqual(values("a @bob:app verify="), [
    "test | a check @bob:app runs after the step: it must pass",
    "clippy | a check @bob:app runs after the step: it must pass",
    "fmt | a check @bob:app runs after the step: it must pass",
  ]);
  assert.deepEqual(ids("a @bob:app verify=test,c|,fmt Do it"), ["clippy"]);
  assert.deepEqual(ids("a @bob:app verify=test,"), ["clippy", "fmt"]);
  assert.deepEqual(ids("a after b #qa:app verify="), ["test"]);
  assert.deepEqual(ids("a @carol:site verify="), [], "a folder the page doesn't know: none");
  assert.deepEqual(ids("a @workiq verify="), [], "@workiq runs no checks");
  // mcp=: that folder's MCP servers, with what each is for.
  assert.deepEqual(values("a @bob:app mcp="), ["github | Issues and pull requests", "jira | an MCP server @bob:app offers"]);
  // skill= and skills=: your skills.
  assert.deepEqual(values("a @bob:app skill="), [
    "adr | Writes architecture decision records", "api | one of your skills", "docs | one of your skills",
  ]);
  assert.deepEqual(ids("a @bob:app skills=adr,"), ["api", "docs"]);
  assert.deepEqual(ids("a @bob:app skills=d"), ["docs", "adr"], "those it starts first, then those with it inside");
  // model=: the models the step's peer lets it pick, for its provider.
  assert.deepEqual(values("a @bob:app model="), [
    "gpt-5.5 | GPT-5.5 · OpenAI · its default · reasoning low–xhigh",
    "claude-opus-5.5 | Claude Opus 5.5 · Anthropic · reasoning high",
  ]);
  assert.deepEqual(ids("a @bob:app model=cl"), ["claude-opus-5.5"]);
  assert.deepEqual(ids("a @bob:app using claude model="), [], "its peer has no Claude");
  assert.ok(asked.includes("@bob:app claude"), "the step's provider is asked for");
  assert.deepEqual(ids("ok approve @me model="), []);
  // effort=: the levels its peers allow that the step's model (else the plan's) supports;
  // all of them while its peers are unknown.
  assert.deepEqual(values("a @bob:app effort="), [
    "low | how hard it reasons", "medium | how hard it reasons: its default", "high | how hard it reasons",
  ]);
  assert.deepEqual(ids("a @bob:app model=claude-opus-5.5 effort="), ["high"]);
  assert.deepEqual(ids("model: claude-opus-5.5\na @bob:app effort="), ["high"]);
  assert.deepEqual(ids("a @carol effort="), ["minimal", "low", "medium", "high", "xhigh", "max"]);
  assert.deepEqual(ids("a @workiq effort="), []);
  // Other options, none.
  assert.deepEqual(ids("a @bob:app attempts="), []);

  // Inserted with the keyboard: a one-value option with a space after it, a list's value
  // without (a comma may follow); undo takes it back.
  const KEYS_KNOWN = KNOWN_VALUES;
  suggest.on(input, true, { value: (t, txt) => suggest.valueChoices(t, txt, KEYS_KNOWN, helpers) });
  const [, list, status] = row.childNodes;
  type("a @bob:app verify=");
  assert.equal(list.hidden, false);
  assert.equal(status.textContent, "3 suggestions for the values of verify=: Up and Down to choose, Enter or Tab to insert, Esc to close.");
  key("ArrowDown");
  key("Enter");
  assert.equal(input.value, "a @bob:app verify=clippy");
  type(",");
  assert.deepEqual(list.options.map((o) => o.textContent.split(" ")[0]), ["test", "fmt"]);
  key("Escape");
  type(" model=c");
  key("Tab");
  assert.equal(input.value, "a @bob:app verify=clippy, model=claude-opus-5.5 ");
  undoLast();
  assert.equal(input.value, "a @bob:app verify=clippy, model=c");
  return "values";
}

function stepsCases() {
  const { suggest, input, row, key, type } = page();
  const PLAN = [
    "claim: C-1 It works",
    "fix @bob:app verify=test Fix the parser",
    "  and its tests",
    "draft @workiq Draft the announcement",
    "ok after fix,draft approve @me Ship it?",
    "ship after ok pr @bob:app",
    "up online @bob",
  ].join("\n");
  const values = (line) => {
    const { text, typing } = typingIn(`${PLAN}\n${line}`);
    return Array.from(suggest.choices(typing, { step: suggest.stepChoices }, typing && text.slice(typing.from, typing.to), text), (c) => `${c.value} | ${c.detail}`);
  };
  const ids = (line) => values(line).map((v) => v.split(" | ")[0]);
  // after: the plan's other steps, each with who runs it and what it does.
  assert.deepEqual(values("check after "), [
    "fix | @bob:app: Fix the parser",
    "draft | @workiq: Draft the announcement",
    "ok | sign-off by @me: Ship it?",
    "ship | pull request from @bob:app",
    "up | online @bob",
  ]);
  assert.deepEqual(ids("check after fix,"), ["draft", "ok", "ship", "up"], "not those it waits for already");
  assert.deepEqual(ids("check after fix,d|,up @bob:app Do"), ["draft"]);
  assert.deepEqual(ids("check after s"), ["ship"]);
  assert.deepEqual(ids("check after ch"), [], "not itself");
  // apply=: the steps it runs after that have work to start from (not a sign-off, a pull
  // request or an availability step); a @workiq step's, the earlier ones that can propose
  // changes.
  assert.deepEqual(ids("check after fix,ok,up,draft #qa:app apply="), ["fix", "draft"]);
  assert.deepEqual(ids("check #qa:app apply="), []);
  assert.deepEqual(ids("send after ok @workiq apply="), ["fix", "draft"]);
  assert.deepEqual(ids("send after ship @workiq apply="), ["fix", "draft"]);

  // Inserted with the keyboard: in after without a space (a comma may follow), apply=
  // with one.
  suggest.on(input, true, { step: suggest.stepChoices });
  const [, list, status] = row.childNodes;
  input.value = `${PLAN}\n`;
  input.setSelectionRange(input.value.length, input.value.length);
  type("check after ");
  assert.equal(list.hidden, false, "it opens as after is typed");
  assert.equal(status.textContent, "5 suggestions for the steps it waits for: Up and Down to choose, Enter or Tab to insert, Esc to close.");
  key("Enter");
  assert.equal(input.value, `${PLAN}\ncheck after fix`);
  type(",d");
  key("Tab");
  type(" #qa:app apply=");
  assert.equal(status.textContent, "2 suggestions for the step whose work it starts from: Up and Down to choose, Enter or Tab to insert, Esc to close.");
  key("ArrowDown");
  key("Enter");
  assert.equal(input.value, `${PLAN}\ncheck after fix,draft #qa:app apply=draft `);
  return "steps";
}

function grammarCases() {
  const { suggest, input, row, key, type } = page();
  const meanings = tokenizer.GRAMMAR.meanings;
  const offered = (withCaret, sources = { key: suggest.keyChoices, line: suggest.lineChoices, kind: suggest.kindChoices }) => {
    const { text, typing } = typingIn(withCaret);
    return Array.from(suggest.choices(typing, sources, typing && text.slice(typing.from, typing.to), text), (c) => `${c.value} | ${c.detail}`);
  };
  const ids = (withCaret) => offered(withCaret).map((v) => v.split(" | ")[0]);

  // Option keys in a step's options: those its kind takes, each with what it means.
  assert.deepEqual(offered("a @bob:app ").slice(0, 2), [
    "verify= | checks run after the step as signed proof of its work",
    "claims= | the claims the step's checks or sign-off prove",
  ]);
  assert.deepEqual(ids("a @bob:app "), ["verify=", "claims=", "skill=", "mcp=", "model=", "effort=", "attempts=", "timeout=", "issue=", "apply=", "base=", "context=", "save=", "agent=",     "workiq=", "os=", "access=", "expect=", "move-after=", "pin=", "force="]);
  assert.deepEqual(ids("p after a pr @bob:app "), ["timeout=", "issue=", "delegate=", "reviewers=", "approvers=", "labels=", "update=", "comments=", "ci=", "tell=", "draft=", "merge="], "a pr step: only what it takes");
  assert.deepEqual(ids("ok after a approve @me "), ["claims=", "skill=", "mcp=", "timeout=", "issue=", "context=", "changes=", "delegate="]);
  assert.deepEqual(ids("l team #q:app "), ["claims=", "skill=", "timeout=", "issue=", "context=", "save=", "workiq=", "levels="]);
  assert.deepEqual(ids("w @workiq "), ["timeout=", "issue=", "apply=", "save=", "agent="]);
  assert.deepEqual(ids("o offline @bob "), [], "an availability step takes no options");
  // A pinned step with a fallback squad (#1050) takes how long it waits on its peer, too.
  assert.deepEqual(ids("f @bob:app or #q ").slice(-2), ["move-after=", "force="], "a fallback step: move-after= too");
  // One without (#1943) takes how long it waits while its peer is away, or pin=strict; a squad
  // step neither.
  assert.ok(!ids("a #q:app ").some((k) => k === "move-after=" || k === "pin="), "a squad step: no move-after= or pin=");
  assert.ok(!ids("a @bob:app pin=strict |Do it").includes("move-after="), "a strict step never moves");
  // Narrowed by what is typed, from its start; not those the step has already.
  assert.deepEqual(ids("a @bob:app s"), ["skill=", "save="]);
  assert.deepEqual(ids("a @bob:app M"), ["mcp=", "model=", "move-after="]);
  assert.deepEqual(ids("a @bob:app fy"), [], "a key fits only from its start");
  assert.deepEqual(ids("p pr @bob:app d"), ["delegate=", "draft="]);
  assert.deepEqual(ids("a @bob:app verify=test skills=adr |Do it"), ["claims=", "mcp=", "model=", "effort=", "attempts=", "timeout=", "issue=", "apply=", "base=", "context=", "save=", "agent=", "workiq=", "os=", "expect=", "move-after=", "pin=", "force="]);
  // A step that only reads takes nothing it would apply, run or reach (#2618).
  assert.deepEqual(ids("a @bob:app access=read |Do it"), ["claims=", "skill=", "model=", "effort=", "timeout=", "issue=", "context=", "save=", "agent=", "workiq=", "os=", "expect=", "move-after=", "pin="]);
  assert.deepEqual(ids("a @bob:app Fix it"), [], "what to do has begun");
  // Every option (not another way to write one) is offered to some step, with its meaning.
  const keys = new Set(["a @bob:app ", "p pr @bob:app ", "ok approve @me ", "l team #q:app ", "f @bob:app or #q "].flatMap(ids));
  const aliases = ["skills", "claim", "reviewer"];
  assert.deepEqual([...keys].sort(), Array.from(tokenizer.GRAMMAR.options).filter((k) => !aliases.includes(k)).map((k) => `${k}=`).sort());
  for (const k of tokenizer.GRAMMAR.options) assert.ok(meanings.options[k], `${k}= means something`);

  // At the start of a line: a new step and the header lines, each with what it means.
  assert.deepEqual(offered(""), [
    "step1 | a new step: its name, then who runs it, its options and what to do",
    ...["claim", "track", "kind", "about", "model", "effort", "context", "tracker", "retro", "resume", "delegate", "checks", "wait"].map((h) => `${h}: | ${meanings.headers[h]}`),
  ]);
  assert.deepEqual(ids("tr"), ["track:", "tracker:"]);
  assert.deepEqual(ids("track: #1\nclaim: C-1 Works\nwait: plan 4\na @x Do\n|\nstep2 @y Go"), ["step3", "claim:", "tracker:", "retro:", "resume:", "delegate:", "checks:", "wait:"],
    "once-only headers the plan has, and below a claim or step those that go before them, aren't offered");
  assert.deepEqual(ids("kind: bug\n|"), ["step1", "claim:", "track:", "about:", "model:", "effort:", "context:", "tracker:", "retro:", "resume:", "delegate:", "checks:", "wait:"]);
  assert.deepEqual(ids("fix"), [], "a step's own name");

  // A step's kind, before who runs it, with after where it can go.
  assert.deepEqual(offered("a "), [
    `after | ${meanings.words.after}`,
    ...tokenizer.GRAMMAR.kinds.map((k) => `${k} | ${meanings.kinds[k]}`),
  ]);
  assert.deepEqual(ids("a p"), ["pr", "pause"]);
  assert.deepEqual(ids("a A"), ["after", "approve"]);
  assert.deepEqual(ids("b after a "), ["approve", "team", "pr", "online", "pause", "offline"], "after is there already");
  assert.deepEqual(ids("a pr "), []);

  // Typed in the box: a letter opens the list; choosing a key inserts key= and opens its
  // values, a kind or a header goes in with a space, after opens the plan's steps.
  suggest.on(input, true, {
    value: (t) => (t.option === "verify" ? [{ value: "test" }, { value: "clippy" }] : []),
    step: suggest.stepChoices,
  });
  const [, list, status] = row.childNodes;
  const labels = () => list.options.map((o) => o.textContent);
  type("fix @bob:app ");
  assert.equal(list.hidden, true, "a space after who runs it doesn't open the list");
  type("ver");
  assert.deepEqual(labels(), [`verify= ${meanings.options.verify}`]);
  assert.equal(status.textContent, "1 suggestion for the options this step takes: Up and Down to choose, Enter or Tab to insert, Esc to close.");
  key("Enter");
  assert.equal(input.value, "fix @bob:app verify=");
  assert.deepEqual(labels(), ["test", "clippy"], "its values open");
  assert.equal(status.textContent, "2 suggestions for the values of verify=: Up and Down to choose, Enter or Tab to insert, Esc to close.");
  key("Enter");
  assert.equal(input.value, "fix @bob:app verify=test");
  type("\n");
  assert.equal(list.hidden, true, "a new line doesn't open the list");
  type("ok af");
  assert.deepEqual(labels(), [`after ${meanings.words.after}`]);
  key("Tab");
  assert.equal(input.value, "fix @bob:app verify=test\nok after ");
  assert.deepEqual(labels(), ["fix @bob:app"], "the plan's steps open");
  key("Enter");
  type(" ap");
  assert.equal(status.textContent, "1 suggestion for the kind of step: Up and Down to choose, Enter or Tab to insert, Esc to close.");
  key("Enter");
  assert.equal(input.value, "fix @bob:app verify=test\nok after fix approve ");
  type("@me\ncl");
  key("Enter");
  assert.equal(input.value, "fix @bob:app verify=test\nok after fix approve @me\nclaim: ");
  return "grammar";
}

function ctrlSpaceCases() {
  const { suggest, input, row, did, key, type } = page();
  input.setAttribute("aria-keyshortcuts", "Control+B Control+I");
  suggest.on(input, true, { value: (t) => (t.option === "verify" ? [{ value: "test" }] : []) });
  const [, list, status] = row.childNodes;
  const labels = () => list.options.map((o) => o.textContent.split(" ")[0]);
  const ctrlSpace = (more = {}) => key(" ", { ctrlKey: true, code: "Space", ...more });
  // The box names it with its other shortcuts.
  assert.equal(input.getAttribute("aria-keyshortcuts"), "Control+B Control+I Control+Space");

  // At the caret, whatever goes there: the options after who runs a step...
  type("fix @bob:app ");
  assert.equal(list.hidden, true);
  const e = ctrlSpace();
  assert.ok(e.defaultPrevented, "Ctrl+Space is the list's");
  assert.deepEqual(did, []);
  assert.equal(list.hidden, false);
  assert.equal(labels()[0], "verify=");
  assert.match(status.textContent, /^21 suggestions for the options this step takes:/);
  // ...staying open as the caret moves in the list, and choosing one opens its values.
  key("ArrowDown");
  key("ArrowUp");
  assert.equal(list.hidden, false);
  key("Enter");
  assert.equal(input.value, "fix @bob:app verify=");
  assert.deepEqual(labels(), ["test"]);
  key("Escape");
  // Right before what to do: the key goes in with a space after it, the caret before it.
  input.value = "fix @bob:app Do it";
  input.setSelectionRange(13, 13);
  ctrlSpace();
  key("ArrowDown");
  key("Enter");
  assert.equal(input.value, "fix @bob:app claims= Do it");
  assert.equal(input.selectionStart, "fix @bob:app claims=".length);
  // An empty line: a step and the header lines; a step's kind after its name.
  input.value = "";
  input.setSelectionRange(0, 0);
  ctrlSpace();
  assert.deepEqual(labels(), ["step1", "claim:", "track:", "kind:", "about:", "model:", "effort:", "context:", "tracker:", "retro:", "resume:", "delegate:", "checks:", "wait:"]);
  key("Escape");
  input.value = "fix ";
  input.setSelectionRange(4, 4);
  ctrlSpace();
  assert.deepEqual(labels(), ["after", "approve", "team", "pr", "online", "pause", "offline"]);
  // Closed with Esc, a space or the caret moving doesn't open it again.
  key("Escape");
  assert.equal(list.hidden, true);
  key("ArrowRight");
  assert.equal(list.hidden, true);
  // Where nothing goes, it says so.
  input.value = "fix @bob:app Do it";
  input.setSelectionRange(input.value.length, input.value.length);
  ctrlSpace();
  assert.equal(list.hidden, true);
  assert.equal(status.textContent, "No suggestions here.");
  // Other keys with Space, and an IME's, aren't it.
  did.length = 0;
  for (const more of [{ shiftKey: true }, { altKey: true }, { metaKey: true }, { isComposing: true }]) {
    input.value = "fix ";
    input.setSelectionRange(4, 4);
    const other = ctrlSpace(more);
    assert.equal(other.defaultPrevented, false, JSON.stringify(more));
    assert.equal(list.hidden, true);
  }
  // Off, the box's other shortcuts stay.
  suggest.on(input, false);
  assert.equal(input.getAttribute("aria-keyshortcuts"), "Control+B Control+I");
  suggest.on(input, true);
  assert.equal(input.getAttribute("aria-keyshortcuts"), "Control+B Control+I Control+Space");

  // A chat message isn't a plan: Ctrl+Space is the browser's there.
  const chat = page();
  chat.suggest.on(chat.input, true, { mention: () => [{ value: "@bob" }] }, { prose: true });
  assert.equal(chat.input.getAttribute("aria-keyshortcuts"), null);
  chat.type("Hi ");
  assert.equal(chat.key(" ", { ctrlKey: true, code: "Space" }).defaultPrevented, false);
  return "ctrlspace";
}

function pageCases() {
  // It loads after the tokenizer, and the page reaches it only once it loaded.
  const html = read("index.html");
  assert.ok(html.indexOf('<script src="/plan-text.js') < html.indexOf('<script src="/plan-suggest.js'), "plan-suggest.js loads after the tokenizer");
  for (const id of ["composer-input", "plan-editor-text"]) {
    const tag = new RegExp(`<textarea id="${id}"[^>]*>`).exec(html)[0];
    assert.ok(!/role=|aria-expanded/.test(tag), `${tag}: the script makes it a combobox`);
  }
  const { app } = require("./app-loader.cjs");
  assert.ok(app.includes('return typeof planSuggest === "undefined" ? null : planSuggest;'));
  for (const call of app.match(/(?<!function )planSuggestions\(\)\S*/g)) assert.match(call, /^planSuggestions\(\)\?\./, call);
  // Both plan text boxes suggest; the composer only in Plan mode; from the peers, folders
  // and squads the page knows (squadTargets, as the plan builder offers them).
  assert.ok(app.includes("planSuggestions()?.on(input, plan, PLAN_SUGGEST_SOURCES);"));
  assert.ok(app.includes("planSuggestions()?.on(editor, true, PLAN_SUGGEST_SOURCES);"));
  assert.match(app, /target: \(\) => planSuggestions\(\)\?\.targetChoices\(state, \{\s*squadTargets, notice: availabilityNotice,/);
  // Issues from the plans in Tasks, written short in the repository the plan tracks in,
  // titled as Track on GitHub looked them up; values from the folder a step's target runs
  // in (as the plan builder finds it) and the agents serving it; steps from the plan.
  assert.match(app, /issue: \(typing, text\) => planSuggestions\(\)\?\.issueChoices\(state, \{\s*repo: planText\.trackerForPlan\(text, tracker\)\?\.repo \?\? null, titles: lookedUpIssues\(\),/);
  assert.match(app, /value: \(typing, text\) => planSuggestions\(\)\?\.valueChoices\(typing, text, state, \{\s*folder: \(target\) => planBuilder\.folderOf\(target\), agents: stepAgents,/);
  assert.ok(app.includes("step: (typing, text) => planSuggestions()?.stepChoices(typing, text) ?? [],"));
  assert.match(app, /function lookedUpIssues\(\) \{\s*const issues = \[\.\.\.trackLookups\.values\(\)\]/);
  assert.ok(read("plan-builder.js").includes("folderOf,"), "the plan builder shares how it finds a step's folder");
  let cases = 0;

  // Without the tokenizer, the box stays plain.
  {
    const p = page({ planText: false });
    p.suggest.on(p.input, true, { target: () => [] });
    assert.deepEqual(p.row.childNodes, [p.input]);
    assert.equal(p.input.getAttribute("role"), null);
    p.key("Enter");
    assert.deepEqual(p.did, ["run", "default Enter"]);
    cases++;
  }
  // A list that fails leaves the box plain: it still takes its keys.
  {
    const p = page();
    p.suggest.on(p.input, true, { target: () => { throw new Error("no peers"); } });
    p.type("fix @");
    assert.match(p.warned.join("\n"), /no peers/);
    assert.equal(p.input.getAttribute("role"), null);
    p.key("Enter");
    assert.deepEqual(p.did, ["run", "default Enter"]);
    assert.equal(p.input.value, "fix @");
    cases++;
  }

  // Its colors are the theme's and meet WCAG AA in the light and dark themes; the active
  // choice is marked by more than its color.
  const css = read("app.css").replace(/\/\*[\s\S]*?\*\//g, "");
  const declarations = (body) => Object.fromEntries([...body.matchAll(/([a-z-][\w-]*)\s*:\s*([^;{}]+)/gi)].map(([, k, v]) => [k, v.trim()]));
  const rules = [...css.matchAll(/([^{}]+)\{((?:[^{}]|\{[^{}]*\})*)\}/g)].map(([, sel, body]) => ({ sel: sel.trim(), body }));
  const bySelector = new Map();
  for (const { sel, body } of rules.filter((r) => !r.sel.startsWith("@"))) {
    for (const s of sel.split(",").map((x) => x.trim())) bySelector.set(s, { ...bySelector.get(s), ...declarations(body) });
  }
  const rule = (sel) => bySelector.get(sel) ?? {};
  const light = rule(":root");
  const dark = { ...light, ...rule(':root[data-theme="dark"]') };
  const media = rules.find((r) => r.sel === "@media (prefers-color-scheme: dark)");
  const auto = { ...light, ...declarations(/:root:not\(\[data-theme\]\)\s*\{([^}]*)\}/.exec(media.body)[1]) };
  const themes = { light, dark, "dark by the system": auto };
  const hex = (value, tokens) => {
    let v = value;
    for (let i = 0; i < 5 && v?.startsWith("var("); i++) v = tokens[v.slice(4, -1)];
    assert.match(v ?? "", /^#[0-9a-f]{6}$/i, `${value} is a theme color`);
    return v.slice(1).match(/../g).map((c) => parseInt(c, 16) / 255);
  };
  const luminance = (rgb) => rgb.map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))
    .reduce((sum, c, i) => sum + c * [0.2126, 0.7152, 0.0722][i], 0);
  const meets = (what, fg, bg, minimum) => {
    assert.match(fg ?? "", /^var\(--[a-z-]+\)$/, `${what} takes its color from the theme`);
    for (const [theme, tokens] of Object.entries(themes)) {
      const [a, b] = [luminance(hex(fg, tokens)), luminance(hex(bg, tokens))];
      const r = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      assert.ok(r >= minimum, `${theme}: ${what} is ${fg} on ${bg}: ${r.toFixed(2)}:1, needs ${minimum}:1`);
    }
  };
  const list = rule(".ps-list");
  const activeRule = rule(".ps-option.active");
  assert.equal(list.background, "var(--surface)");
  for (const bg of [list.background, activeRule.background]) {
    meets("a choice", rule(".ps-option").color, bg, 4.5);
    meets("a choice's value", rule(".ps-option .ps-value").color, bg, 4.5);
    meets("whether it is online", rule(".ps-option .ps-detail").color, bg, 4.5);
    cases++;
  }
  const bar = /^inset 3px 0 0 (var\(--[a-z-]+\))$/.exec(activeRule["box-shadow"] ?? "");
  assert.ok(bar, "the active choice has a bar on its left");
  meets("the active choice's bar", bar[1], activeRule.background, 3);
  assert.match(css, /@media \(forced-colors: active\) \{[^}]*\}[^}]*\}[^}]*\.ps-option\.active \{ outline: 2px solid Highlight;/);
  return `page (${cases} cases)`;
}

const sections = {
  choices: choicesCases, keys: keysCases, issues: issuesCases, values: valuesCases, steps: stepsCases,
  grammar: grammarCases, ctrlspace: ctrlSpaceCases, page: pageCases,
};
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
const done = chosen.map((name) => {
  assert.ok(sections[name], `no section ${name}`);
  return sections[name]();
});
console.log(`ok: ${done.join("; ")}`);
