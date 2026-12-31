// The model and effort the Resume… dialog runs a failed step again with (#3830, ui/resume.js):
// the lists its peer or squad offers (ui/models.js), first what it ran with; another place
// offers its own; and the request names only what changed. The dialog runs on the small fake
// page of tests/fake-page.cjs, with the agent's answers played by a fake fetch. tests/ui.rs
// runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
Object.defineProperties(Element.prototype, {
  type: { get() { return this.getAttribute("type") ?? ""; }, set(v) { this.setAttribute("type", v); } },
  tagName: { get() { return this.localName.toUpperCase(); } },
  childElementCount: { get() { return this.children.length; } },
});

const light = { id: "light", efforts: ["low", "medium"] };
const big = { id: "big", efforts: ["low", "medium", "high"] };
const plain = { id: "plain" };
const peer = (name, share, models, offers) => ({
  name, capabilities: ["copilot"], shares: [{ name: share }], models: { copilot: models }, offers: { copilot: offers },
});
const peers = [
  peer("w1", "app", { default: "light", effort: "low" }, [light, big, plain]),
  peer("w2", "app", { allowed: ["light"], efforts: ["low", "medium"] }, [light, big]),
  // In the squad, but without the step's folder: its model isn't offered.
  peer("w3", "docs", {}, [{ id: "elsewhere", efforts: ["high"] }]),
  // An older peer: it lists no models.
  { name: "old", capabilities: ["copilot"], shares: [{ name: "app" }] },
  // One runs big at low only; the other allows every level, but not big.
  peer("x1", "app", { efforts: ["low"] }, [light, big]),
  peer("x2", "app", { allowed: ["light"] }, [{ ...light, efforts: ["low", "medium", "high"] }, big]),
];
const squad = (name, ...members) => ({ name, members: members.map((m) => ({ name: m, online: true })) });
const squads = [squad("devs", "w1", "w2", "w3"), squad("mix", "x1", "x2")];

const requests = [];
let answer;
// Plays the reads of the places, when set: from the query, their answer or a promise of it.
let placements = null;
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    requests.push({ path: p, body: options.body, signal: options.signal });
    const query = p.split("/resume-preview/placements")[1];
    const { status = 200, body } = query === undefined ? answer : await placements(query);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: () => {}, openRun: () => {}, state: { tasks: [], runs: [], peers, squads },
});
for (const file of ["models.js", "resume.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
mount(fs.readFileSync(path.join(ui, "index.html"), "utf8"), "dialog", 'id="resume-dialog"');
document.body.append(sandbox.el("dialog", { id: "run-dialog" }), sandbox.el("h2", { id: "tasks-h", tabindex: "-1" }));
$("#resume-form").reset = () => {};
sandbox.initResumeDialog();
const opener = sandbox.el("button", { type: "button" });
document.body.append(opener);

const failed = (step, more = {}) => ({
  step, peer: "w1", on: "@w1:app", movable: true, places: ["@w2:app", "@old:app", "#devs:app"], send_back: ["impl"],
  runs_if_sent_back: ["impl", step], timeout_secs: null, timed_out: null, takes_model: true, provider: "copilot",
  model: "light", effort: "medium", ...more,
});
async function open(...steps) {
  answer = { body: {
    placements_pending: placements ? true : undefined,
    steps: [{ step: "impl", status: "done", after: [] }, ...steps.map((f) => ({ step: f.step, status: "failed", after: ["impl"] }))],
    reused: ["impl"], runs: steps.map((f) => f.step), failed: steps,
  } };
  await sandbox.openResumeDialog("r1", opener);
}
const part = (name, step = "join") => document.getElementById(`resume-${name}-${step}`);
const texts = (select) => select.querySelectorAll("option").map((o) => o.textContent);
const pick = (select, value) => {
  select.value = value;
  return fire(select, "change");
};
async function resume(status = 200, body = { plan: 4, run: "r2", steps: {} }) {
  answer = { status, body };
  await fire($("#resume-form"), "submit");
  assert.equal(requests.at(-1).path, "/api/runs/r1/resume");
  return JSON.parse(requests.at(-1).body).steps;
}

async function cases() {
  // What its peer offers, first what it ran with, labelled above and hinted below.
  await open(failed("join"));
  assert.deepEqual(texts(part("model")), ["light (as it ran)", "big", "plain"]);
  assert.deepEqual(texts(part("effort")), ["medium (as it ran)", "low"]);
  for (const [name, label] of [["model", "Model"], ["effort", "Reasoning"]]) {
    const field = part(name).closest("label");
    assert.equal(field.children[0].textContent, label);
    assert.equal(field.children.at(-1).id, part(name).getAttribute("aria-describedby"));
  }
  assert.ok(part("named-model").closest("label").hidden);
  assert.deepEqual(await resume(), {}, "as it ran, it isn't named");

  // The levels follow the model; both are sent, and only what changed.
  await open(failed("join"));
  await pick(part("model"), "big");
  assert.deepEqual(texts(part("effort")), ["medium (as it ran)", "low", "high"]);
  await pick(part("effort"), "high");
  assert.deepEqual(await resume(), { join: { how: "again", model: "big", effort: "high" } });
  await open(failed("join"));
  await pick(part("effort"), "low");
  assert.deepEqual(await resume(), { join: { how: "again", effort: "low" } });

  // A level the new model lacks goes, and the kept one shows as the model takes it.
  await open(failed("join", { model: "big", effort: "high" }));
  await pick(part("effort"), "low");
  await pick(part("model"), "plain");
  assert.ok(part("effort").disabled);
  assert.deepEqual(texts(part("effort")), ["None for this model"]);
  await pick(part("model"), "light");
  assert.ok(!part("effort").disabled);
  assert.deepEqual(texts(part("effort")), ["medium (nearest to high, as it ran)", "low"]);
  assert.deepEqual(await resume(), { join: { how: "again", model: "light" } });

  // Elsewhere, that place's own: a model it doesn't allow is dropped, and says so when kept.
  await open(failed("join"));
  await pick(part("model"), "big");
  await pick(part("effort"), "high");
  await pick(part("on"), "@w2:app");
  assert.deepEqual(texts(part("model")), ["light (as it ran)"]);
  assert.equal(part("model").value, "");
  assert.deepEqual(await resume(), { join: { how: "again", on: "@w2:app" } });
  await open(failed("join", { model: "big", effort: "high" }));
  await pick(part("on"), "@w2:app");
  assert.equal(texts(part("model"))[0], "big (as it ran, not offered here)");
  assert.equal(texts(part("effort"))[0], "high (as it ran, not offered here)");

  // A squad: what its members that share the step's folder offer between them.
  await pick(part("on"), "#devs:app");
  assert.deepEqual(texts(part("model")), ["big (as it ran)", "light", "plain"]);

  // A peer that lists none takes a model by name; with no name, the agent refuses it and the
  // dialog keeps what was chosen.
  await open(failed("join", { model: null, effort: null }));
  assert.equal(texts(part("model"))[0], "light (default)");
  await pick(part("on"), "@old:app");
  assert.deepEqual(texts(part("model")), ["Its default", "Another model…"]);
  await pick(part("model"), "*other*");
  const name = part("named-model");
  assert.ok(!name.closest("label").hidden);
  assert.equal(document.activeElement, name);
  const refusal = 'step join: "" isn\'t a model name';
  assert.deepEqual(await resume(400, { error: refusal }), { join: { how: "again", on: "@old:app", model: "" } });
  assert.equal($("#resume-error").textContent, refusal);
  assert.equal(part("model").value, "*other*");
  name.value = " o9 ";
  await fire(name, "input");
  assert.deepEqual(await resume(), { join: { how: "again", on: "@old:app", model: "o9" } });

  // Its work sent back, it takes neither; run again after all, it keeps the choice.
  await open(failed("join"));
  await pick(part("model"), "big");
  const how = (value) => {
    const radio = $("#resume-failed").querySelector(`input[value="${value}"]`);
    radio.checked = true;
    return fire(radio, "change");
  };
  await how("send_back");
  assert.ok(part("model").disabled && part("effort").disabled);
  await how("again");
  assert.ok(!part("model").disabled && !part("effort").disabled);
  assert.equal(part("model").value, "big");
  await how("send_back");
  assert.deepEqual(await resume(), { join: { how: "send_back" } });

  // Each step has its own; one that runs no model has none.
  await open(failed("join"), failed("other"), failed("ship", { takes_model: false, model: null, effort: null }));
  assert.equal(part("model", "ship"), null);
  assert.equal(part("effort", "ship"), null);
  await pick(part("model", "other"), "big");
  assert.deepEqual(await resume(), { other: { how: "again", model: "big" } });

  // A squad's levels are those its members that take the model run it at, not those of others.
  await open(failed("join", { on: "#mix:app", effort: null }));
  assert.ok(texts(part("effort")).includes("high"));
  await pick(part("model"), "big");
  assert.ok(!texts(part("effort")).some((t) => /^(medium|high)/.test(t)), texts(part("effort")).join());

  await placeCases();
}

// The places of a chosen model or effort (#3830): asked for that step alone, and shown instead.
async function placeCases() {
  const settle = () => new Promise((done) => { setImmediate(done); });
  const asked = () => requests.map((r) => r.path.split("/resume-preview/placements")[1]).filter((q) => q !== undefined);
  const row = (...places) => ({ body: { failed: [{ step: "join", places }] } });
  const places = () => part("on").querySelectorAll("option").map((o) => o.getAttribute("value"));
  const note = () => part("placing").textContent;
  const all = ["@w2:app", "@old:app", "#devs:app"];
  const step = () => failed("join", { places: undefined });
  const start = async (answers) => {
    requests.length = 0;
    placements = (query) => answers[query];
    await open(step());
    await settle();
  };

  // A place that takes the model stays chosen; one that doesn't is no longer offered.
  await start({
    "": row(...all), "?step=join&model=big": row("@old:app", "#devs:app"), "?step=join&model=big&effort=high": row("#devs:app"),
  });
  assert.deepEqual(places(), ["", ...all]);
  assert.equal(note(), "");
  await pick(part("on"), "#devs:app");
  assert.deepEqual(asked(), [""], "a place alone changes no other place");
  await pick(part("model"), "big");
  await settle();
  assert.deepEqual(places(), ["", "@old:app", "#devs:app"]);
  assert.equal(part("on").value, "#devs:app");
  await pick(part("effort"), "high");
  await settle();
  assert.deepEqual(places(), ["", "#devs:app"]);
  assert.deepEqual(asked(), ["", "?step=join&model=big", "?step=join&model=big&effort=high"]);
  assert.match(note(), /^Finished checking/);
  assert.deepEqual(await resume(), { join: { how: "again", on: "#devs:app", model: "big", effort: "high" } });

  // One that can't take a typed model goes, with that model, which only it let be typed: the
  // places are again those of the step as it ran, and the step still says why.
  await start({ "": row(...all), "?step=join&model=o%2F9": row("#devs:app"), "?step=join": row(...all) });
  await pick(part("on"), "@old:app");
  await pick(part("model"), "*other*");
  part("named-model").value = "o/9";
  await fire(part("named-model"), "input");
  assert.deepEqual(asked(), [""], "not while it's typed");
  await fire(part("named-model"), "change");
  await settle();
  await settle();
  assert.deepEqual(asked(), ["", "?step=join&model=o%2F9", "?step=join"]);
  assert.equal(part("on").value, "");
  assert.deepEqual(places(), ["", ...all]);
  assert.match(note(), /^@old:app can't take step join/);
  assert.deepEqual(await resume(), {});

  // The latest choice's answer counts, whichever comes last, the first read's too.
  const held = {};
  requests.length = 0;
  placements = (query) => new Promise((done) => { held[query] = done; });
  await open(step());
  await pick(part("model"), "big");
  await settle();
  await pick(part("effort"), "high");
  await settle();
  assert.ok(requests.find((r) => r.path.endsWith("model=big")).signal.aborted);
  held["?step=join&model=big&effort=high"](row("#devs:app"));
  await settle();
  held["?step=join&model=big"](row("@w2:app"));
  held[""](row(...all));
  await settle();
  assert.deepEqual(places(), ["", "#devs:app"]);
  await resume();

  // Another model… without its name ends the check before it: its answer changes nothing, and the
  // choice after it is checked anew, the one it ran with too.
  requests.length = 0;
  placements = (query) => (query === "" ? row(...all) : new Promise((done) => { held[query] = done; }));
  await open(step());
  await settle();
  await pick(part("on"), "@old:app");
  await pick(part("effort"), "low");
  await settle();
  assert.match(note(), /^Checking where/);
  await pick(part("model"), "*other*");
  assert.ok(requests.find((r) => r.path.endsWith("join&effort=low")).signal.aborted);
  assert.equal(note(), "");
  held["?step=join&effort=low"](row("#devs:app"));
  await settle();
  assert.equal(part("on").value, "@old:app");
  assert.deepEqual(places(), ["", ...all]);
  assert.equal(note(), "");
  await pick(part("effort"), "");
  await pick(part("model"), "");
  await settle();
  assert.deepEqual(asked(), ["", "?step=join&effort=low", "?step=join"]);
  held["?step=join"](row("@old:app"));
  await settle();
  assert.deepEqual(places(), ["", "@old:app"]);
  assert.deepEqual(await resume(), { join: { how: "again", on: "@old:app" } });

  // A failed check says so, and leaves the places and the choice as they were.
  await start({ "": row(...all), "?step=join&model=big": { body: { refused: "no such step" } } });
  await pick(part("model"), "big");
  await settle();
  assert.match(note(), /^Couldn't check where step join can run .*: no such step$/);
  assert.deepEqual(places(), ["", ...all]);
  assert.deepEqual(await resume(), { join: { how: "again", model: "big" } });
}

cases().then(() => {
  console.log("ok: Resume… runs a failed step again on a model and effort its peer or squad offers");
}, (err) => {
  console.error(err);
  process.exit(1);
});
