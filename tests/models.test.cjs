// Cases for the model lists (ui/models.js) the Run task form and the plan builder show:
// what a worker lets peers pick (the models it allows, else all its account offers), what
// several allow together, and the reasoning levels a model takes. tests/ui.rs runs this
// with node.
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const code = fs.readFileSync(path.join(__dirname, "..", "ui", "models.js"), "utf8");
const { modelMenu, effortChoices, fitEffort, modelOptionText, effortRange, modelsByVendor, modelsSummary, squadMember } =
  vm.runInThisContext(`${code}\n;({ modelMenu, effortChoices, fitEffort, modelOptionText, effortRange, modelsByVendor, modelsSummary, squadMember })`);

const opus = { id: "claude-opus-5.5", name: "Claude Opus 5.5", vendor: "Anthropic", multiplier: "3", efforts: ["low", "medium", "high", "max"] };
const gpt = { id: "gpt-5.5", name: "GPT-5.5", vendor: "OpenAI", multiplier: "1", efforts: ["low", "medium", "high", "xhigh"] };
// It takes no reasoning level (its offer says none).
const mini = { id: "gpt-5-mini", name: "GPT-5 mini", vendor: "OpenAI", multiplier: "0" };

// A worker that allows any model offers all its account lists, its defaults selected.
const worker = { models: { copilot: { default: "claude-opus-5.5", effort: "max" } }, offers: { copilot: [opus, gpt, mini] } };
let menu = modelMenu([worker], "copilot");
assert.deepStrictEqual(menu.models.map((m) => m.id), ["claude-opus-5.5", "gpt-5.5", "gpt-5-mini"]);
assert.strictEqual(menu.defaultModel, "claude-opus-5.5");
assert.strictEqual(menu.defaultEffort, "max");
assert.strictEqual(menu.other, false, "it lists them: none by name");
assert.deepStrictEqual(menu.efforts, ["minimal", "low", "medium", "high", "xhigh", "max"]);
// Reasoning: the levels the model supports, the default as the model takes it.
assert.deepStrictEqual(effortChoices(menu, ""), { levels: ["low", "medium", "high", "max"], fitted: "max", fixed: false });
assert.deepStrictEqual(effortChoices(menu, "gpt-5.5"), { levels: ["low", "medium", "high", "xhigh"], fitted: "xhigh", fixed: false });
assert.deepStrictEqual(effortChoices(menu, "GPT-5-MINI"), { levels: [], fitted: null, fixed: true });
// A model it doesn't list (named by hand): every level it allows.
assert.strictEqual(effortChoices(menu, "o9").levels.length, 6);

// A worker that limits them offers only those (one its account doesn't list, by name)
// and the levels it allows; with no defaults set: the first model, the least level.
const picky = { models: { copilot: { allowed: ["gpt-5.5", "o9"], efforts: ["low", "medium"] } }, offers: { copilot: [gpt] } };
menu = modelMenu([picky], "copilot");
assert.deepStrictEqual(menu.models.map((m) => [m.id, m.efforts]), [["gpt-5.5", gpt.efforts], ["o9", null]]);
assert.strictEqual(menu.defaultModel, "gpt-5.5");
assert.strictEqual(menu.defaultEffort, "low");
assert.deepStrictEqual(menu.efforts, ["low", "medium"]);
assert.deepStrictEqual(effortChoices(menu, "gpt-5.5").levels, ["low", "medium"]);
assert.strictEqual(menu.other, false);

// An older peer, or Claude and Codex (no list): a model may be named.
menu = modelMenu([{ models: {} }], "claude");
assert.deepStrictEqual([menu.models, menu.other, menu.defaultModel], [[], true, null]);
assert.strictEqual(modelMenu([], "copilot").other, true, "no peer to ask");

// Several (Any peer, a squad's members): what they allow together, and no defaults.
menu = modelMenu([worker, picky], "copilot");
assert.deepStrictEqual(menu.models.map((m) => m.id), ["claude-opus-5.5", "gpt-5.5", "gpt-5-mini", "o9"]);
assert.deepStrictEqual([menu.defaultModel, menu.defaultEffort], [null, null]);
assert.strictEqual(menu.efforts.length, 6);

// Run task on this agent and Describe: defaults first, then vendor groups, then a name.
const { modelPickerOptions, OTHER_MODEL } = vm.runInThisContext("({ modelPickerOptions, OTHER_MODEL })");
const sonnet = { id: "claude-sonnet-5.5", vendor: "Anthropic", efforts: ["low", "medium", "high"] };
const local = { ...worker, offers: { copilot: [gpt, opus, sonnet, mini] } };
const pick = (agent, provider = "copilot", model = "", effort = "", name = "") =>
  modelPickerOptions([agent], provider, { model, effort, name }, true);
const defaults = pick(local);
assert.deepStrictEqual(defaults.models.map((o) => o.options ? [o.label, ...o.options.map((m) => m.value)] : [o.value, o.text]), [
  ["", "claude-opus-5.5 (default)"],
  ["OpenAI", "gpt-5.5", "gpt-5-mini"],
  ["Anthropic", "claude-sonnet-5.5"],
  [OTHER_MODEL, "Another model…"],
]);
assert.deepStrictEqual(defaults.efforts.map((o) => o.text), ["max (this agent's default)", "low", "medium", "high"]);
assert.deepStrictEqual([defaults.model, defaults.effort], ["", ""]);

// Describe can use the default or a named model while the account's list loads.
const delegating = { ...local, offers: {} };
const previous = { model: "", effort: "", name: "" };
const pending = modelPickerOptions([delegating], "copilot", previous, true, true);
assert.deepStrictEqual(pending.models, [
  { value: "", text: "claude-opus-5.5 (default)" },
  { value: "*listing*", text: "Listing the models your account offers…", disabled: true },
  { value: OTHER_MODEL, text: "Another model…" },
]);
assert.strictEqual(pending.model, "", "drafting with the default stays possible");
assert.deepStrictEqual(pick(delegating).models, [pending.models[0], pending.models[2]]);
assert.deepStrictEqual(modelPickerOptions([local], "copilot", previous, true, true).models, defaults.models);

const other = pick(local, "claude", OTHER_MODEL, "low", "claude-sonnet-5.5");
assert.deepStrictEqual(other.models, [{ value: "", text: "Its default" }, { value: OTHER_MODEL, text: "Another model…" }]);
assert.deepStrictEqual([other.model, other.effort], [OTHER_MODEL, "low"]);

const chosen = pick(local, "copilot", "claude-sonnet-5.5", "low");
assert.deepStrictEqual([chosen.model, chosen.effort], ["claude-sonnet-5.5", "low"]);
assert.deepStrictEqual(chosen.efforts.map((o) => o.text), ["high (nearest to this agent's default, max)", "low", "medium"]);
const fixed = pick(local, "copilot", "gpt-5-mini", "low");
assert.strictEqual(fixed.fixed, true);
assert.strictEqual(fixed.effort, "");
assert.deepStrictEqual(fixed.efforts, [{ value: "", text: "None for this model" }]);
// A model typed by name also changes Reasoning, even when it happens to be listed.
assert.strictEqual(pick(local, "copilot", OTHER_MODEL, "low", " GPT-5-MINI ").fixed, true);

// Describe's first choices are plan drafting's own defaults (#4403), not the agent's (opus at max),
// which stay to be picked; `runsAt` is the level the draft runs at.
const drafting = (defaults, provider = "copilot", model = "", effort = "") =>
  modelPickerOptions([local], provider, { model, effort, name: "" }, true, false, false, defaults);
const drafts = drafting({ model: "GPT-5.5", effort: "medium" });
assert.strictEqual(drafts.models[0].text, "gpt-5.5 (drafting default)");
assert.deepStrictEqual(drafts.models.flatMap((o) => o.options ?? [o]).map((o) => o.value),
  ["", "claude-opus-5.5", "claude-sonnet-5.5", "gpt-5-mini", OTHER_MODEL]);
assert.deepStrictEqual(drafts.efforts.map((o) => o.text), ["medium (drafting default)", "low", "high", "xhigh"]);
assert.deepStrictEqual([drafts.effort, drafts.runsAt], ["", "medium"]);
assert.strictEqual(drafting({ model: "gpt-5.5", effort: "medium" }, "copilot", "", "high").runsAt, "high");
// No model of its own: the agent's. A level the model lacks: the nearest below it.
assert.deepStrictEqual([drafting({ model: null, effort: "xhigh" })].map((d) => [d.models[0].text, d.efforts[0].text, d.runsAt]),
  [["claude-opus-5.5 (drafting default)", "high (nearest to the drafting default, xhigh)", "high"]]);
assert.deepStrictEqual([drafting({ model: "gpt-5-mini", effort: "high" })].map((d) => [d.efforts[0].text, d.runsAt]),
  [["None for this model", null]]);

// Refreshed settings keep what is still allowed, but drop the rest, including a free name.
const limited = {
  ...local,
  models: { copilot: {
    default: "claude-opus-5.5", allowed: ["claude-opus-5.5", "claude-sonnet-5.5"],
    effort: "medium", efforts: ["low", "medium"],
  } },
};
const kept = pick(limited, "copilot", chosen.model, chosen.effort);
assert.deepStrictEqual([kept.model, kept.effort], ["claude-sonnet-5.5", "low"]);
assert.deepStrictEqual(kept.models.map((o) => o.value), ["", "claude-sonnet-5.5"]);
assert.deepStrictEqual(kept.efforts.map((o) => o.text), ["medium (this agent's default)", "low"]);
const gone = pick(limited, "copilot", "gpt-5.5", "high");
assert.deepStrictEqual([gone.model, gone.effort], ["", ""]);
assert.strictEqual(pick(limited, "copilot", OTHER_MODEL).model, "");

// Reasoning's first choice names where its default comes from (#2332): the default a peer sets,
// by the name the page shows it by (#1890), as the model takes it; the least level an agent
// allows when it sets no default; the model's own when it sets neither; each peer's for several.
const reasoning = (agents, local = false, model = "") =>
  modelPickerOptions(agents, "copilot", { model, effort: "", name: "" }, local).efforts[0].text;
const named = { ...local, name: "worker" };
assert.strictEqual(reasoning([named]), "max (worker's default)");
assert.strictEqual(reasoning([named], false, "gpt-5.5"), "xhigh (nearest to worker's default, max)");
globalThis.peerShown = (name) => (name === "worker" ? "Build box" : name);
assert.strictEqual(reasoning([named]), "max (Build box's default)");
delete globalThis.peerShown;
assert.strictEqual(reasoning([{ ...picky, name: "picky" }]), "low (the least level picky allows)");
assert.strictEqual(reasoning([{ name: "plain", models: {}, offers: { copilot: [gpt] } }]), "The model's own default");
assert.strictEqual(reasoning([{ models: {}, offers: { copilot: [gpt] } }], true), "The model's own default");
assert.strictEqual(reasoning([named, { ...picky, name: "picky" }]), "Each peer's default");

// A level fitted to a model as the worker fits it (src/models.rs fit_effort).
assert.strictEqual(fitEffort("max", ["low", "medium", "high"]), "high");
assert.strictEqual(fitEffort("minimal", ["low", "high"]), "low");
assert.strictEqual(fitEffort("medium", ["medium"]), "medium");
assert.strictEqual(fitEffort("high", []), null);

// Short option labels, vendors in the order they come, ranges and summaries.
assert.strictEqual(modelOptionText(opus), "claude-opus-5.5 · 3x");
assert.strictEqual(modelOptionText({ id: "o9" }), "o9");
assert.deepStrictEqual(modelsByVendor([opus, gpt, mini]).map(([v, l]) => [v, l.length]), [["Anthropic", 1], ["OpenAI", 2]]);
assert.strictEqual(effortRange(["max", "low", "none"]), "low–max");
assert.strictEqual(effortRange([]), null);
assert.strictEqual(
  modelsSummary({ allowed: ["gpt-5.5"], efforts: ["low", "medium"] }),
  "gpt-5.5 · low reasoning · only gpt-5.5 · levels low, medium",
);
assert.strictEqual(modelsSummary({ allowed: ["a", "b", "c", "d"] }), "a · only 4 models");
assert.strictEqual(modelsSummary(undefined), "its default model");

// A squad member as the squad dialog and card describe it: what it runs, where, and
// whether any step can go to it.
const label = (p) => ({ copilot: "Copilot", claude: "Claude", codex: "Codex" })[p];
assert.deepStrictEqual(squadMember({
  capabilities: ["copilot"], owner: "worker", role: "tester",
  models: { copilot: { default: "claude-opus-5.5", effort: "max" } }, shares: [{ name: "data" }],
}, label), { takes: true, text: "digital worker of worker · tester · Copilot (claude-opus-5.5, max reasoning) · folders data" });
assert.deepStrictEqual(squadMember({
  capabilities: ["copilot", "claude"], models: { copilot: { allowed: ["gpt-5.5"] } },
  shares: [{ name: "data" }, { name: "demo", team: true }],
}, label), { takes: true, text: "Copilot (gpt-5.5), Claude · folders data, demo (team plan)" });
// A delegate-only agent (no providers, no team plan) takes none: plans hand it nothing.
assert.deepStrictEqual(squadMember({ capabilities: [], shares: [] }, label), {
  takes: false, why: "it runs no models (it only delegates)",
  text: "takes no squad steps: it runs no models (it only delegates)",
});
assert.deepStrictEqual(squadMember({ capabilities: ["codex"], shares: [], owner: "ana" }, label), {
  takes: false, why: "it shares no folder with you",
  text: "digital worker of ana · takes no squad steps: it shares no folder with you",
});
// A lead with no providers of its own takes team steps: its team plan runs them.
assert.deepStrictEqual(squadMember({ capabilities: [], shares: [{ name: "demo", team: true }] }, label),
  { takes: true, text: "team steps only · folders demo (team plan)" });

const { planModelOptions } = vm.runInThisContext("({ planModelOptions })");
const also = {
  models: { copilot: { default: "CLAUDE-OPUS-5.5", allowed: [opus.id, gpt.id, "o9"], efforts: ["low", "high"] } },
  offers: { copilot: [opus, gpt] },
};
const planPick = (agents, model = null, effort = null) =>
  planModelOptions(new Map([["copilot", agents]]), { model, effort });
const common = planPick([worker, also], gpt.id, "HIGH");
assert.deepStrictEqual(common.models.map((o) => o.options ? [o.label, ...o.options.map((m) => m.value)] : [o.value, o.text]), [
  ["", "claude-opus-5.5 (each peer's default)"],
  ["Anthropic", opus.id],
  ["OpenAI", gpt.id],
]);
assert.deepStrictEqual([common.model, common.effort], [gpt.id, "high"]);
assert.deepStrictEqual(common.efforts.map((o) => o.value), ["", "low", "high"]);
assert.strictEqual(planPick([worker, picky]).models[0].text, "Each step's peer default");
assert.strictEqual(planPick([worker, {}]).models.at(-1).value, OTHER_MODEL, "one peer lists nothing");
assert.strictEqual(planPick([worker], mini.id).fixed, true, "reasoning follows the model");
const typed = planPick([worker, also], mini.id, "max");
assert.deepStrictEqual([typed.model, typed.effort], [mini.id, "max"], "keep explicit lines even if not offered together");
const mixed = planModelOptions(new Map([
  ["copilot", [also]],
  ["claude", [{ models: { claude: { efforts: ["low"] } } }]],
]), { model: null, effort: null });
assert.deepStrictEqual(mixed.models, [{ value: "", text: "Each step's peer default" }]);
assert.deepStrictEqual(mixed.efforts.map((o) => o.value), ["", "low"], "reasoning spans providers");

const { chatModelOptions } = vm.runInThisContext("({ chatModelOptions })");
const chatResponder = {
  exact_effort: true,
  models: { copilot: { default: "large", allowed: ["large", "small", "quick", "gone"], effort: "low", efforts: ["low", "medium", "high"] } },
  offers: { copilot: [
    { id: "large", efforts: ["low", "medium"] },
    { id: "small", efforts: ["high", "max"] },
    { id: "quick", efforts: [] },
  ] },
};
const chatPick = (model = "", effort = "", agent = chatResponder, provider = "copilot") =>
  chatModelOptions(agent, provider, { model, effort });
const values = (options) => options.flatMap((o) => o.options ? values(o.options) : [o.value]);

const chatDefaults = chatPick();
assert.deepStrictEqual(values(chatDefaults.models), ["", "small", "quick"]);
assert.strictEqual(chatDefaults.models[0].text, "large (default)");
assert.strictEqual(chatDefaults.efforts[0].text, "low (default)");
assert.deepStrictEqual([chatDefaults.model, chatDefaults.effort, chatDefaults.valid], ["", "", true]);

const chatChosen = chatPick("small", "high");
assert.deepStrictEqual(values(chatChosen.efforts), ["", "high"], "only efforts both allowed and supported");
assert.deepStrictEqual([chatChosen.model, chatChosen.effort, chatChosen.valid], ["small", "high", true]);
const chatFixed = chatPick("quick");
assert.deepStrictEqual([values(chatFixed.efforts), chatFixed.fixed], [[""], true]);

const incompatible = chatPick("small", "medium");
assert.strictEqual(incompatible.effort, "medium", "a model change does not quietly revert a selected effort");
assert.strictEqual(incompatible.efforts.at(-1).disabled, true);
assert.strictEqual(incompatible.valid, false);
const unavailable = chatPick("small", "high", { ...chatResponder, offers: { copilot: [{ id: "large", efforts: ["low"] }] } });
assert.deepStrictEqual([unavailable.model, unavailable.effort, unavailable.valid], ["small", "high", false]);
assert.strictEqual(unavailable.models.at(-1).disabled, true);

const legacy = chatPick("small", "", { ...chatResponder, exact_effort: false });
assert.deepStrictEqual(values(legacy.efforts), [""], "an older worker can use its default, not an exact effort");
const claude = chatPick("", "", { exact_effort: true, models: { claude: { allowed: ["other"], effort: "minimal" } } }, "claude");
assert.strictEqual(claude.models[0].text, "other (default)");
assert.strictEqual(claude.efforts[0].text, "low (default)");
assert.strictEqual(values(claude.efforts).includes("minimal"), false);

const uiDir = path.join(path.dirname(__dirname), "ui");
const page = fs.readFileSync(path.join(uiDir, "index.html"), "utf8");
assert.match(page, /<fieldset id="chat-ask" aria-label="Ask an agent" hidden>/);
assert.match(page, /<select id="chat-responder" aria-label="Responder"/);
for (const [id, name] of [["chat-model", "Model"], ["chat-effort", "Reasoning"]]) {
  assert.match(page, new RegExp(`<span class="visually-hidden">${name}</span>\\s*<select id="${id}"`));
}
assert.match(page, /id="chat-context"[^>]+role="status"/);
const fields = {};
const previewWrites = [];
for (const id of ["chat-responder", "chat-model", "chat-effort"]) {
  fields[id] = { value: "", parentElement: {}, replaceChildren() { this.options = Array.from(arguments); } };
}
Object.assign(fields, {
  "chat-ask": {}, "chat-error": {}, "chat-help-lookup": {}, "chat-help-audience": {},
  "send-btn": {
    label: {}, attrs: {},
    querySelector() { return this.label; },
    setAttribute(name, value) { this.attrs[name] = String(value); },
    getAttribute(name) { return name in this.attrs ? this.attrs[name] : null; },
    hasAttribute(name) { return name in this.attrs; },
    removeAttribute(name) { delete this.attrs[name]; },
  },
  // As in a browser: its text is that of the parts it holds.
  "chat-audience": {
    parts: [],
    replaceChildren(...parts) { this.parts = parts; },
    get textContent() { return this.parts.map((part) => (typeof part === "string" ? part : part.text)).join(""); },
    set textContent(text) { this.parts = [text]; },
  },
  "chat-input": { value: "", focus() {}, addEventListener(event, fn) { this[event] = fn; } },
  "chat-lookup": { checked: true }, "chat-lookup-error": {},
  "chat-lookup-preview": {
    set textContent(text) { previewWrites.push(text); },
    get textContent() { return previewWrites.at(-1) ?? ""; },
  },
  "chat-lookup-options": {}, "chat-new-ask": {}, "feed": {},
  // Its words whole on one line too (#1676): its text is that of the parts it holds.
  "chat-workiq-hint": {
    parts: [],
    replaceChildren(...parts) { this.parts = parts; },
    get textContent() { return this.parts.map((part) => (typeof part === "string" ? part : part.text)).join(""); },
  },
  "ask-feed": { hidden: true, replaceChildren() {}, append() {} },
  "chat-context": {
    replaceChildren() { this.children = []; },
    append(...nodes) { this.children.push(...nodes); },
  },
});
const posted = [];
const previewReplies = [];
const timers = new Map();
let now = 0;
function advance(ms) {
  now += ms;
  for (const [fn, at] of timers) {
    if (at > now) continue;
    timers.delete(fn);
    fn();
  }
}
async function replyWithPreview(words, peers) {
  previewReplies.shift()({ words, peers });
  await new Promise(setImmediate);
}

const dispatched = [];
const snippet = '<img src=broken> An excerpt, not an instruction.';
const fakeChat = { active: "ask", lookupTexts: new Map(), m365: { account: null, agents: [] }, thread: { id: null, turns: [] } };
const fakeState = {
  mode: "chat", tasks: [], me: { providers: ["claude"], exact_effort: true },
  peers: [Object.assign({ id: "named-peer", chat_context: true, shares: [{ name: "data" }], capabilities: ["copilot"] }, chatResponder),
    { id: "source-peer", chat_context: true, capabilities: [] }],
};
const renderer = slice("function chatAskTargets()", "function updateChatAudience()");
const submitter = slice("async function submitComposer(", "// ---------- allowlist ----------");
const inputBinding = slice('$("#chat-input").addEventListener("input",', '$("#chat-input").addEventListener("keydown",');
const { renderChatAsk, showChatContext, submitComposer } = vm.runInContext(
  [code, renderer, submitter, inputBinding, ";({ renderChatAsk, showChatContext, submitComposer })"].join(String.fromCharCode(10)),
  Object.assign(loadApp({}), {
    state: fakeState, chat: fakeChat, workiq: null, AbortController, crypto: require("node:crypto").webcrypto,
    // The conversation a question shows in (#1744), drawn on these fake elements.
    document: { activeElement: null },
    setTimeout(fn, delay) { timers.set(fn, now + delay); return fn; },
    clearTimeout(fn) { timers.delete(fn); },
    $: (sel) => fields[sel.slice(1)],
    el: (tag, attrs, ...children) => Object.assign({ tag, children, append(...more) { this.children.push(...more); } }, attrs),
    providerLabel: (value) => value, chatName: (id) => id,
    authLost: false, composerBusy: false, updateComposer() {}, toast() {},
    upsertTask(task) { dispatched.push(task); },
    api: async (url, opts) => {
      posted.push([url, JSON.parse(opts.body)]);
      if (url.endsWith("context-preview")) return new Promise((resolve) => previewReplies.push(resolve));
      if (!url.endsWith("ask")) return { sent: 1 };
      if (!JSON.parse(opts.body).lookup_context) return { target: "named-peer", context: { status: "skipped" } };
      return { target: "named-peer", context: { status: "available", excerpts: [
        { text: snippet, source: { peer: "named-peer", share: "data", file: "chat-context/note.txt", line: 2 } },
      ] } };
    },
  }),
);

async function checkChatSubmit() {
  renderChatAsk();
  assert.strictEqual(fields["send-btn"].disabled, true, "no implicit recipient");
  fields["chat-responder"].value = "named-peer:copilot";
  renderChatAsk();
  fields["chat-model"].value = "small";
  renderChatAsk();
  fields["chat-effort"].value = "high";
  renderChatAsk();
  // Help names the responder, its name whole on one line (#1676), and where its
  // answer shows: in the conversation (#1744), and under Tasks.
  const audience = fields["chat-audience"].parts.map((part) => (typeof part === "string" ? part : [part.class, part.text]));
  assert.deepStrictEqual(audience, ["Send only your question to ", ["whole-word", "named-peer."], " Its answer shows here and under Tasks."]);
  assert.ok(fields["chat-audience"].hidden);
  assert.equal(fields["chat-help-audience"].textContent, fields["chat-audience"].textContent);
  const type = (text) => {
    fields["chat-input"].value = text;
    fields["chat-input"].input();
  };
  const note = fields["chat-lookup-preview"];
  const send = fields["send-btn"];
  assert.equal(note.textContent, "", "no lookup preview before typing");
  type("Question");
  assert.strictEqual(note.textContent, "Checking what the lookup sends...");
  // Busy while it checks (#2670): it says so and keeps its focus, aria-disabled, and sends nothing.
  assert.strictEqual(send.getAttribute("aria-disabled"), "true", "wait for what the lookup would send");
  assert.strictEqual(send.disabled, false);
  assert.strictEqual(send.label.textContent, "Checking…");
  advance(400);
  assert.deepStrictEqual(posted.pop(), ["/api/chat/context-preview", { target: "named-peer", prompt: "Question" }]);
  await replyWithPreview(["server-word"], ["source-peer"]);
  assert.strictEqual(note.textContent,
    "Looks up context: the hashed words server-word go to source-peer. A peer can guess common words from them.");
  assert.equal(fields["chat-help-lookup"].textContent, note.textContent);
  assert.strictEqual(send.disabled, false);
  assert.strictEqual(send.getAttribute("aria-disabled"), null);

  const dropdowns = ["chat-responder", "chat-model", "chat-effort"].map((id) => fields[id]);
  const options = dropdowns.map((select) => select.options);
  const assertOptionsStay = () => dropdowns.forEach((select, i) => assert.strictEqual(select.options, options[i]));
  const lastPreview = note.textContent;
  const writes = previewWrites.length;
  type("Revised");
  assertOptionsStay();
  assert.strictEqual(previewWrites.length, writes, "typing never empties or rewrites the hint");
  assert.strictEqual(note.ariaBusy, "true");
  assert.strictEqual(send.label.textContent, "Checking…");
  assert.strictEqual(send.getAttribute("aria-disabled"), "true");
  await submitComposer();
  assert.strictEqual(posted.length, 0, "the earlier preview cannot be used to send changed text");

  advance(399);
  type("Revised question");
  advance(399);
  type("Revised question ");
  advance(399);
  assert.strictEqual(posted.length, 0, "debounce restarts after the last edit");
  advance(1);
  assert.deepStrictEqual(posted.pop(), ["/api/chat/context-preview", { target: "named-peer", prompt: "Revised question" }]);
  assert.strictEqual(note.textContent, lastPreview, "the completed preview stays through the request");
  assert.strictEqual(note.ariaBusy, "true");
  await replyWithPreview(["revised"], ["source-peer"]);
  assertOptionsStay();
  assert.strictEqual(note.ariaBusy, "false");
  assert.strictEqual(send.label.textContent, "Ask agent");

  fakeState.peers = [...fakeState.peers.map((peer) => ({ ...peer, load: 2 })).reverse(),
    { id: "old-peer", chat_context: false, capabilities: [] }];
  renderChatAsk();
  advance(400);
  assertOptionsStay();
  assert.strictEqual(posted.length, 0, "load, order and peers that cannot take a lookup do not refresh it");
  assert.strictEqual(send.disabled, false);

  fakeState.peers = [...fakeState.peers, { id: "new-source", chat_context: true, capabilities: [] }];
  renderChatAsk();
  assertOptionsStay();
  assert.strictEqual(send.getAttribute("aria-disabled"), "true");
  advance(400);
  assert.deepStrictEqual(posted.pop(), ["/api/chat/context-preview", { target: "named-peer", prompt: "Revised question" }]);
  await replyWithPreview(["revised"], ["source-peer", "new-source"]);
  await submitComposer();
  // Each question goes with its own id, a ULID (#2064).
  const withId = ([route, { question_id: id, ...body }]) => {
    assert.match(id, /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/);
    return [route, body];
  };
  assert.deepStrictEqual(withId(posted.pop()), ["/api/chat/ask", {
    target: "named-peer", provider: "copilot", prompt: "Revised question", model: "small", effort: "high",
    lookup_context: true, context_peers: ["source-peer", "new-source"],
  }]);
  const panel = fields["chat-context"];
  const excerpt = panel.children[1].children[0].children[0];
  assert.strictEqual(excerpt.tag, "p");
  assert.strictEqual(excerpt.text, snippet, "retrieved text is a text property, not markup");
  assert.strictEqual(dispatched.length, 1);
  assert.strictEqual(dispatched[0].context, undefined, "context is not stored in tasks");
  showChatContext({ status: "unavailable", excerpts: [] });
  assert.strictEqual(panel.children[0].text, "Context is unavailable.");
  showChatContext();
  assert(panel.hidden && panel.children.length === 0, "ephemeral results can be cleared");

  const peerPreview = note.textContent;
  fields["chat-input"].value = "Next question";
  fields["chat-responder"].value = "local:claude";
  renderChatAsk();
  assert.strictEqual(note.textContent, "Checking what the lookup sends...", "don't show another responder's preview");
  fields["chat-responder"].value = "named-peer:copilot";
  renderChatAsk();
  assert.strictEqual(note.textContent, peerPreview, "keep this responder's last preview when returning to it");
  assert.strictEqual(note.ariaBusy, "true");

  fields["chat-lookup"].checked = false;
  fields["chat-input"].value = "Without context";
  renderChatAsk();
  assert.strictEqual(fields["chat-lookup-preview"].textContent, "No peer will receive a context lookup.");
  await submitComposer();
  assert.deepStrictEqual(posted.splice(0).map(withId), [["/api/chat/ask", {
    target: "named-peer", provider: "copilot", prompt: "Without context", model: "small", effort: "high",
    lookup_context: false,
  }]]);
  assert(panel.hidden, "opt-out is not shown as a failed lookup");
  fakeChat.active = "all";
  fields["chat-input"].value = "Plain text";
  await submitComposer();
  const [route, { send_id: sendId, ...plain }] = posted.pop();
  assert.deepStrictEqual([route, plain], ["/api/chat", { text: "Plain text" }]);
  assert.match(sendId, /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/, "a message to all goes with its send_id (#2670)");
  console.log("ok: model lists and chat composer");
}

// Settings › Drafting plans (#4403): plan drafting's own defaults, on the fake page.
async function checkDraftDefaults() {
  const { Element, Node, document, $, fire, mountSettings } = require("./fake-page.cjs");
  const ui = path.join(__dirname, "..", "ui");
  mountSettings(fs.readFileSync(path.join(ui, "index.html"), "utf8"));
  const requests = [];
  let answer = () => ({ model: "claude-opus-5.5", effort: "high", usual: [] });
  const page = loadApp({ document, Node, HTMLElement: Element, console,
    state: { me: { ...local, providers: ["copilot"] } } });
  vm.runInContext(code, page, { filename: "models.js" });
  page.api = async (url, options = {}) => {
    requests.push([options.method ?? "GET", url, options.body ? JSON.parse(options.body) : null]);
    return answer();
  };
  page.initDraftDefaults();
  const [model, name, effort, save, cancel, status, error] = ["default-model", "default-model-name", "default-effort",
    "defaults-save", "defaults-cancel", "defaults-status", "defaults-error"].map((id) => $(`#draft-${id}`));
  const box = $('[data-setting="draft-plans"]');
  const shown = () => [model.value, effort.value, save.disabled, cancel.disabled];
  const pick = (field, value, type = "change") => {
    field.value = value;
    return fire(field, type);
  };
  const submit = () => fire($("#draft-defaults-form"), "submit");
  const value = () => vm.runInContext("draftDefaultsValue(draftDefaults)", page);

  // Nothing can be changed until the agent says what is saved, and a failed read says why.
  assert.deepStrictEqual([model.disabled, effort.disabled, save.disabled, status.textContent], [true, true, true, "Loading…"]);
  const works = answer;
  answer = () => { throw new Error("the agent is busy"); };
  await page.loadDraftDefaults();
  assert.deepStrictEqual([error.textContent, status.textContent, model.disabled, value()], ["the agent is busy", "", true, "Couldn't be read"]);

  answer = works;
  await page.loadDraftDefaults();
  assert.deepStrictEqual(requests.at(-1), ["GET", "/api/plans/draft/defaults", null]);
  assert.deepStrictEqual(shown(), ["claude-opus-5.5", "high", true, true]);
  assert.strictEqual(error.textContent, "");
  assert.strictEqual(value(), "claude-opus-5.5 · high reasoning");
  assert.deepStrictEqual(model.querySelectorAll("option").map((o) => o.value),
    ["", "gpt-5.5", "gpt-5-mini", "claude-opus-5.5", "claude-sonnet-5.5", OTHER_MODEL]);
  assert.deepStrictEqual(effort.querySelectorAll("option").map((o) => o.value), ["minimal", "low", "medium", "high", "xhigh", "max"]);
  assert.match(box.querySelector(".setting-what").textContent, /default for tasks is separate/);

  // Cancel puts back what is saved; reading again, or a live update, keeps what isn't saved yet.
  await pick(effort, "low");
  assert.deepStrictEqual(shown(), ["claude-opus-5.5", "low", false, false]);
  await page.loadDraftDefaults();
  page.renderDraftDefaults();
  assert.strictEqual(effort.value, "low");
  await fire(cancel, "click");
  assert.deepStrictEqual(shown(), ["claude-opus-5.5", "high", true, true]);

  // Saving sends both, null for the agent's own default, with Save busy meanwhile.
  await pick(model, "");
  await pick(effort, "medium");
  let reply;
  answer = () => new Promise((resolve) => { reply = resolve; });
  const saving = submit();
  assert.deepStrictEqual(requests.at(-1), ["POST", "/api/plans/draft/defaults", { model: null, effort: "medium" }]);
  assert.deepStrictEqual([save.textContent, save.getAttribute("aria-disabled"), model.disabled, effort.disabled], ["Saving…", "true", true, true]);
  reply({ model: null, effort: "medium", usual: [] });
  await saving;
  assert.deepStrictEqual(shown(), ["", "medium", true, true]);
  assert.deepStrictEqual([save.textContent, model.disabled, status.textContent], ["Save", false, "Saved. The next draft uses these."]);
  assert.strictEqual(value(), "This agent's default model · medium reasoning");

  // A model by name: needed before anything is sent, and shown though no provider lists it.
  await pick(model, OTHER_MODEL);
  assert.deepStrictEqual([$("#draft-default-model-name-field").hidden, document.activeElement === name], [false, true]);
  const sent = requests.length;
  await submit();
  assert.deepStrictEqual([requests.length, name.getAttribute("aria-invalid")], [sent, "true"]);
  assert.match(error.textContent, /^Name the model/);
  await pick(name, " o9 ", "input");
  assert.strictEqual(name.getAttribute("aria-invalid"), null);

  // Refused: the agent's words, and what was picked stays to change or save again.
  answer = () => { throw new Error("o9 isn't a model you may use"); };
  await submit();
  assert.deepStrictEqual([error.textContent, model.value, name.value, save.disabled], ["o9 isn't a model you may use", OTHER_MODEL, " o9 ", false]);
  answer = () => ({ model: "o9", effort: "medium", usual: [] });
  await submit();
  assert.deepStrictEqual(requests.at(-1)[2], { model: "o9", effort: "medium" });
  assert.deepStrictEqual(shown(), ["o9", "medium", true, true]);
  assert.strictEqual($("#draft-default-model-name-field").hidden, true);

  // Signed in to two providers, it lists only the models of the one drafts run on, which the
  // agent checks and saves the model for.
  page.state.me = { ...page.state.me, providers: ["copilot", "claude"],
    offers: { ...local.offers, claude: [{ id: "claude-only", efforts: ["low", "high"] }] } };
  const own = { model: null, effort: "high" };
  answer = () => ({ ...own, usual: [], providers: [{ provider: "copilot", ...own }, { provider: "claude", ...own }] });
  await page.loadDraftDefaults();
  const listed = model.querySelectorAll("option").map((o) => o.value);
  assert.deepStrictEqual([listed.includes("gpt-5.5"), listed.includes("claude-only")], [true, false]);
  console.log("ok: Settings' Drafting plans");
}

(async () => {
  await checkChatSubmit();
  await checkDraftDefaults();
  // A draft under way in Describe, with these lists (#4403).
  process.stdout.write(require("node:child_process").execFileSync(process.execPath, [path.join(__dirname, "plan_draft_run.test.cjs")]));
})().catch((error) => { console.error(error); process.exitCode = 1; });
