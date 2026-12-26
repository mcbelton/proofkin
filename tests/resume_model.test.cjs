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
];
const squads = [{ name: "devs", members: ["w1", "w2", "w3"].map((name) => ({ name, online: true })) }];

const requests = [];
let answer;
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    requests.push({ path: p, body: options.body });
    const { status = 200, body } = answer;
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
}

cases().then(() => {
  console.log("ok: Resume… runs a failed step again on a model and effort its peer or squad offers");
}, (err) => {
  console.error(err);
  process.exit(1);
});
