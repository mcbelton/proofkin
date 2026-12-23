// WCAG regressions on the factory's own DOM and handlers, using the Node page harness.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const contrastOf = require("./factory-contrast.cjs");

const controls = 'button, input:not([type="hidden"]), select, textarea, a[href], summary';
const named = `${controls}, progress, [tabindex], [role=tab], [role=radio], [role=tablist], [role=radiogroup]`;
const clean = (text) => text.replace(/\s+/g, " ").trim();
const desc = (n) => !n ? "missing node" : n.id ? `#${n.id}` : `${n.localName}.${n.className} ${clean(n.textContent).slice(0, 40)}`;

function visible(n) {
  for (let at = n; at?.localName; at = at.parentNode) {
    if (at.hidden || at.hasAttribute("inert") || (at.localName === "dialog" && !at.open)) return false;
    const parent = at.parentNode;
    if (parent?.localName === "details" && !parent.open && at !== parent.querySelector("summary")) return false;
  }
  return true;
}

function stops(root) {
  return root.querySelectorAll(`${controls}, [tabindex]`).filter((n) => {
    if (!visible(n) || n.disabled || n.getAttribute("tabindex") === "-1") return false;
    if (!n.matches('input[type="radio"][name]')) return true;
    // A native radio group is one Tab stop (its checked choice), not one per option.
    const group = root.querySelectorAll('input[type="radio"][name]').filter((r) =>
      r.getAttribute("name") === n.getAttribute("name") && visible(r) && !r.disabled);
    return n === (group.find((r) => r.checked) ?? group[0]);
  });
}

module.exports = async function accessibility({ $, document, fire, ui, F, NAME, AGENT, route, agentWith, open, release, sandbox, workMetrics }) {
  const contrast = contrastOf(fs.readFileSync(path.join(ui, "app.css"), "utf8"), desc);
  const ref = (n, attr) => (n.getAttribute(attr) ?? "").split(/\s+/).filter(Boolean).map((id) => {
    const target = document.getElementById(id);
    assert.ok(target, `${desc(n)}: ${attr} points at missing #${id}`);
    return target;
  });
  const text = (n) => n?.matches?.('[aria-hidden="true"]') ? "" : n?.childNodes
    ? clean(n.childNodes.map(text).join(" ")) : clean(n?.textContent ?? "");
  const name = (n) => {
    const label = ref(n, "aria-labelledby").map(text).join(" ") || n.getAttribute("aria-label");
    if (label) return clean(label);
    const labels = document.querySelectorAll("label").filter((l) =>
      l.hasAttribute("for") ? l.getAttribute("for") === n.id : l.querySelector(controls) === n);
    return labels.map(text).join(" ") || (n.matches("button, summary, a[href], h1, h2, h3, h4, h5, h6") ? text(n) : "");
  };
  const audit = (root) => {
    assert.ok(visible(root), `${desc(root)} should be shown`);
    const nodes = [root, ...root.querySelectorAll("*")].filter(visible);
    const ids = nodes.map((n) => n.id).filter(Boolean);
    assert.equal(new Set(ids).size, ids.length, `${desc(root)} has duplicate visible ids`);
    for (const n of nodes) {
      ref(n, "aria-describedby");
      ref(n, "aria-controls");
      if (n.matches(named)) assert.ok(name(n), `no name for ${desc(n)}`);
      assert.ok(Number(n.getAttribute("tabindex")) <= 0, `${desc(n)} jumps the keyboard order`);
      if (n.localName === "dialog") {
        assert.ok([null, "dialog", "alertdialog"].includes(n.getAttribute("role")) && name(n), `${n.id} must be a named dialog`);
      }
      if (n.matches("ol, ul, [role=list]")) {
        // Safari drops implicit list semantics for lists styled without markers.
        const markerless = n.matches(".list, .factory-rows, .factory-items, .factory-problems, .factory-failing, .factory-grants, .factory-trend");
        const role = n.getAttribute("role") ?? (markerless ? null : "list");
        assert.equal(role, "list", `${desc(n)} must expose a list`);
        for (const item of n.children) {
          assert.equal(item.getAttribute("role") ?? (item.localName === "li" ? "listitem" : null), "listitem", desc(item));
        }
      }
      if (n.localName === "fieldset") assert.ok(text(n.querySelector("legend")), `${desc(n)} needs a legend`);
    }
    const tabbable = stops(root);
    for (const n of tabbable) assert.ok(!n.closest('[aria-hidden="true"]'), `${desc(n)} is tabbable but hidden from AT`);
    contrast(nodes, tabbable);
  };
  const focusIs = (n) => {
    assert.ok(n && n.isConnected && visible(n) && !n.disabled, `${desc(n)} cannot receive focus`);
    assert.equal(document.activeElement, n, `expected focus on ${desc(n)}`);
  };
  const key = async (value) => assert.ok((await fire(document.activeElement, "keydown", { key: value })).defaultPrevented, `${value} should be handled`);
  const inOrder = (root, ...items) => {
    const order = stops(root);
    let before = -1;
    for (const item of items) {
      const n = typeof item === "string" ? root.querySelector(item) : item;
      const i = order.indexOf(n);
      assert.ok(i > before, `${desc(root)}: expected ${typeof item === "string" ? item : desc(item)} next in keyboard order`);
      before = i;
    }
  };

  const at = "2026-03-02T10:00:00Z";
  const passed = { id: "ev-1", build: "0123456789ab", by: "boss", started: at, state: "passed", gate: { passed: true }, recommended: route };
  const failed = { ...passed, id: "ev-2", state: "failed", gate: { passed: false, reasons: ["Missed a case"] } };
  const report = { ...failed, verified: true, cases: [{ id: "E1", requirement: "R1" }], adversarial: "v1",
    candidates: [route], repetitions: 1, done: 1, total: 1,
    results: [{ candidate: route, gate: failed.gate, requirements: { R1: 0 }, adversarial: { passed: 1, total: 1 }, p95_secs: 1, attempts: 1 }],
    runs: [{ state: "done", case: "E1", repetition: 1, candidate: 0, passed: false, error: "Missed the source", output: "A sample answer" }] };
  const problem = { error: false, message: "Ask for just the tool it needs", path: "/capabilities/mcp", fix: "Name read_report" };
  const draft = { problems: [problem, { ...problem, error: true, message: "A required check is not offered" }], blueprint: {
    title: "Support triage", purpose: "Reads incoming reports", requirements: [{ id: "R1", text: "Cite the report" }],
    capabilities: { access: "read-only", mcp: [{ server: "reader", tools: [] }] },
    model: { providers: ["copilot", "claude"], candidates: [route] },
    evals: { cases: [{ id: "E1", requirement: "R1", input: "Summarize this report" }] }, deploy: { folders: ["reports"] },
  } };
  const agent = agentWith({ waiting: 1, evaluations: [failed, passed], has_draft: true,
    releases: [release("1.0.0", ["reports"], { increases: ["A new check"] }), release("0.9.0", ["reports"]),
      release("1.1.0", [], { state: "pending-approval", pending: [{ approver: "me" }] })],
    history: [{ at, by: "boss", what: "Released" }],
    deployments: [{ worker: NAME, version: "1.0.0", state: "deployed", running: true, folders: ["reports"] }],
    choices: { providers: ["copilot", "claude"], peers: ["reviewer"], skills: [{ name: "review" }], topics: ["reports"],
      folders: [{ name: "reports", access: "read-only", checks: ["test"], mcp: [{ server: "reader", tools: ["read_report"] }] }] },
    watch: { enabled: true, incident_open: true, fail_after: 2, next_run: at,
      last: { at, outcome: "failed", version: "1.0.0", failed: ["E1"] },
      trend: [{ ts: Date.parse(at) / 1000, pass_rate: 0.8, ok: false }],
      incidents: [{ kind: "opened", ts: Date.parse(at) / 1000, text: "The gate failed" }] },
    proposals: [{ id: "imp-1", at, basis: "1.0.0", evaluation: passed, build: passed.build, observations: ["O1"], unwritten: ["O1-R1"],
      diff: ["+ added", "- removed"], failures: [{ case: "E1", why: "Missing source" }],
      comparison: { verdict: "better", text: "It passed more of its cases than 1.0.0 did.",
        active: { evaluation: "ev-2", build: "fedcba987654", version: "1.0.0", state: "failed", gate: false, model: "copilot:gpt-5", own: { passed: 0, total: 1 }, adversarial: { passed: 1, total: 1 } },
        proposal: { evaluation: "ev-1", build: passed.build, state: "passed", gate: true, model: "copilot:gpt-5", own: { passed: 1, total: 1 }, adversarial: { passed: 1, total: 1 } },
        cases: [{ case: "E1", active: { passed: 0, total: 1 }, proposal: { passed: 1, total: 1 }, change: "improved" }] } }],
    watch_status: { state: "attention", monitoring: false, drift: "incident", open: 1, observations: 2, last_observed: at, text: "Its drift watch has an incident open; 1 observed failure has no proposal" },
    monitoring: { enabled: false, total: 2, observations: [
      { id: "O2", kind: "drift-incident", happened: at, observed: at, version: "1.0.0", summary: "The drift run failed E1",
        evidence: { evaluation: "ev-2", own: { passed: 0, total: 1 }, failed_cases: ["E1"], link: "/api/factory/evaluations/ev-2" },
        regression: [{ id: "O2-R1", from_case: "E1", requirement: "R1", expect: ["contains"], todo: "Ask it from another angle" }] },
      { id: "O1", kind: "failed-task", happened: at, observed: at, version: "1.0.0", summary: "A task failed its checks", proposal: "imp-1",
        evidence: { worker: NAME, task_id: 7, attempts: 2, checks: { passed: 1, total: 2 }, secs: 40 },
        regression: [{ id: "O1-R1", todo: "Write the input it failed on" }] }] },
    publication: { peers: ["reviewer"], versions: ["1.0.0"] },
  });
  sandbox.state.approvals = [{ title: `Release agent ${NAME} 1.1.0?`, text: "The evaluation passed." }];
  sandbox.state.agents = [{ name: "replacement" }];
  const entries = [{ name: "catalog-agent", version: "1.0.0", publisher: "reviewer", publisher_id: "peer-reviewer", description: "Reads reports", access: "read-only" }];
  const listed = [agentWith({ name: "old-triage", state: "retired" }), agent];
  const evidence = { evaluation: "ev-1", signer: "boss", here: true, pass_rate: 1, cases: 1, adversarial: { passed: 1, total: 1 }, model: "copilot", finished: at };
  const found = { outcome: "ambiguous", needs: ["Cite the report", "access:full"], matches: [
    { agent: NAME, version: "1.0.0", title: "Support triage", standing: "usable", fit: 0.5, evidence,
      covered: [{ need: "Cite the report", by: "R1", pass_rate: 1 }], gaps: [{ need: "access:full", why: "it asks for read-only access" }] },
    { agent: "catalog-agent", version: "1.0.0", standing: "needs-approval", publisher: "reviewer", fit: 0.5,
      evidence: { ...evidence, signer: "reviewer", here: false }, covered: [{ need: "Cite the report", by: "R1" }], gaps: [],
      notes: ["it waits for the owner's sign-off here"] },
  ], passed_over: [{ agent: "old-triage", version: "0.9.0", why: "old-triage is retired" }] };
  const answers = {
    "GET /api/factory/agents": { agents: listed },
    "GET /api/factory/templates": { templates: [{ name: "researcher", title: "Researcher", purpose: "Finds sources", access: "read-only", eval_cases: 3 }] },
    "GET /api/factory/catalog": { entries },
    "GET /api/factory/evaluations/ev-2": report,
    [`GET ${AGENT}/metrics?since=7d`]: { agent: NAME, versions: [{ version: "1.0.0", tasks: 1, done: 1, failed: 0, refused: 0, attempts: 1, p50_secs: 1, p95_secs: 1 }] },
    [`GET ${AGENT}/releases/1.0.0`]: { manifest_sha256: "abcd", signer: "boss", signer_id: "test-key", previous: "0.9.0", diff: ["Changed instructions"] },
    [`GET ${AGENT}/releases/1.0.0/work?since=7d`]: workMetrics("1.0.0"),
    [`GET ${AGENT}/comparable`]: { tasks: [{ run: "h1", step: "a", skill: "review", duration_ms: 600000, ended_unix_ms: Date.parse(at) }], median_ms: 600000, omitted: 1, gaps: [] },
    [`POST /api/factory/drafts/${NAME}/check`]: { passed: false, grants: [{ folder: "reports", access: "read-only" }], problems: [problem] },
    [`PUT ${AGENT}/monitoring`]: { enabled: false, confirm_needed: true, estimate: { model_calls: 0, days: 30, failed_tasks: 1, drift_incidents: 1, observations_a_week: 1,
      runs_per_regression_case: 3, drift_tasks_a_day: 2, drift_tasks_per_case_a_day: 1, text: "It makes no model calls; 2 failures in 30 days." } },
    "POST /api/factory/matches": found,
    "POST /api/factory/drafts": found,
  };
  open(agent, draft, answers);
  await F.loadFactory();
  const card = $('[aria-labelledby="factory-h"]');
  inOrder(card, "#factory-new-btn", "#factory-find-btn", "#factory-catalog-btn", "#factory-list button", ".factory-retired summary");
  audit(card);
  const retired = $(".factory-retired details");
  retired.open = true;
  inOrder(card, ".factory-retired summary", '.factory-retired [data-agent="old-triage"] button');
  audit(card);
  retired.open = false;

  const newAgent = $("#factory-new-btn");
  const newDialog = $("#factory-new-dialog");
  await fire(newAgent, "click");
  focusIs($("#factory-name"));
  $("#factory-templates input[value=researcher]").checked = true;
  $("#factory-templates input[value='']").checked = false;
  await fire($("#factory-new-form"), "submit");
  assert.equal($("#factory-new-error").getAttribute("role"), "alert");
  assert.match($("#factory-new-error").textContent, /Enter a name/);
  inOrder(newDialog, "#factory-name", "#factory-templates input:checked", "#factory-description", "#factory-new-cancel", "#factory-new-submit");
  audit(newDialog);
  await key("Escape");
  assert.ok(!newDialog.open);
  focusIs(newAgent);
  await fire(newAgent, "click");
  await fire($("#factory-new-cancel"), "click");
  assert.ok(!newDialog.open);
  focusIs(newAgent);

  // An offer of the agents that fit: its line is a status, each match's button and the
  // passed-over list come before Cancel and Create as a variant, the one primary button.
  await fire(newAgent, "click");
  $("#factory-name").value = "triage-variant";
  await fire($("#factory-new-form"), "submit");
  assert.equal($("#factory-new-offer").getAttribute("role"), "status");
  assert.equal($("#factory-new-submit").textContent, "Create as a variant");
  inOrder(newDialog, "#factory-name", "#factory-description", `#factory-new-matches [data-match="${NAME}@1.0.0"] button`,
    '#factory-new-matches [data-match="catalog-agent@1.0.0"] button', "#factory-new-matches .factory-passed summary",
    "#factory-new-cancel", "#factory-new-submit");
  $("#factory-new-matches .factory-passed").open = true;
  audit(newDialog);
  await key("Escape");
  assert.ok(!newDialog.open);
  focusIs(newAgent);

  const findBtn = $("#factory-find-btn");
  const find = $("#factory-find-dialog");
  await fire(findBtn, "click");
  focusIs($("#factory-find-goal"));
  await fire($("#factory-find-form"), "submit");
  assert.equal($("#factory-find-error").getAttribute("role"), "alert");
  focusIs($("#factory-find-goal"));
  inOrder(find, "#factory-find-goal", "#factory-find-needs", "#factory-find-cancel", "#factory-find-submit");
  audit(find);
  $("#factory-find-goal").value = "Cite the report";
  await fire($("#factory-find-form"), "submit");
  assert.equal($("#factory-find-offer").getAttribute("role"), "status");
  inOrder(find, "#factory-find-goal", "#factory-find-needs", `[data-match="${NAME}@1.0.0"] button`,
    '[data-match="catalog-agent@1.0.0"] button', "#factory-find-matches .factory-passed summary", "#factory-find-new",
    "#factory-find-cancel", "#factory-find-submit");
  audit(find);
  $("#factory-find-matches .factory-passed").open = true;
  audit(find);
  await key("Escape");
  assert.ok(!find.open);
  focusIs(findBtn);
  await fire(findBtn, "click");
  await fire($("#factory-find-cancel"), "click");
  assert.ok(!find.open);
  focusIs(findBtn);

  const catalogBtn = $("#factory-catalog-btn");
  const catalog = $("#factory-catalog-dialog");
  await fire(catalogBtn, "click");
  const catalogClose = $("#factory-catalog-close");
  focusIs(catalogClose);
  inOrder(catalog, "#factory-catalog-close", "#factory-catalog-list input", "#factory-catalog-list button", "#factory-catalog-shared button");
  audit(catalog);
  const importBtn = $("#factory-catalog-list button");
  $("#factory-catalog-list input").checked = true;
  importBtn.focus();
  const importing = fire(importBtn, "click");
  focusIs($("#confirm-cancel"));
  audit($("#confirm-dialog"));
  await key("Escape");
  await importing;
  focusIs(importBtn);
  await F.loadFactoryCatalog();
  const refreshedImport = $("#factory-catalog-list button");
  focusIs(refreshedImport);
  $("#factory-catalog-list input").checked = true;
  const reimporting = fire(refreshedImport, "click");
  await F.loadFactoryCatalog();
  focusIs($("#confirm-cancel"));
  await key("Escape");
  await reimporting;
  const latestImport = $("#factory-catalog-list button");
  focusIs(latestImport);
  $("#factory-catalog-list input").checked = true;
  const disappearing = fire(latestImport, "click");
  entries.length = 0;
  await F.loadFactoryCatalog();
  await key("Escape");
  await disappearing;
  focusIs(catalogClose);
  audit(catalog);
  await fire(catalogClose, "click");
  assert.ok(!catalog.open);
  focusIs(catalogBtn);
  await fire(catalogBtn, "click");
  await key("Escape");
  assert.ok(!catalog.open);
  focusIs(catalogBtn);

  const opener = $("#factory-list button");
  const dialog = $("#factory-agent-dialog");
  await fire(opener, "click");
  const fields = {
    overview: ["#factory-check-btn", "#factory-deprecate-btn", "#factory-retire-btn", ".factory-history-box summary"],
    blueprint: ['[role=radio][data-mode=form]', "#fcfg-title", "#fcfg-purpose", "#fcfg-add-req", "#fcfg-instructions", "#factory-form-save"],
    evaluate: ["#factory-last-open", "#factory-candidates input", "#factory-reps", "#factory-estimate-btn"],
    reports: ["#factory-report-pick", ".factory-matrix-wrap", ".factory-failing summary", ".factory-output"],
    releases: ["#factory-rel-eval", "#factory-rel-version", "#factory-rel-note", "#factory-release-btn", ".factory-release-details summary",
      "#factory-work-version", "#factory-work-window", '[aria-label="Production work"]', '[aria-label="Production work"] button',
      "#factory-base-list button", "#factory-base-skill", 'input[name="factory-base-how"]', "#factory-base-minutes", "#factory-base-save"],
    deployments: ["#factory-dep-version", "#factory-dep-canary", "#factory-dep-start", "#factory-deploy-btn", "#factory-rb-version", "#factory-rb-reason", "#factory-rollback-btn", "#factory-bud-tasks", "#factory-budgets-clear", "#factory-budgets-btn"],
    metrics: ["#factory-met-since", "#factory-metrics .factory-matrix-wrap"],
    drift: ["#factory-watch-review", "#factory-monitoring-show", "#factory-watch-when", "#factory-watch-fail", "#factory-watch-pause", "#factory-watch-btn"],
    improve: ["#fobs-O2", '[data-observation="O2"] .factory-release-details button', "#fobs-O1", '[data-observation="O1"] .factory-actions button',
      'input[name="fcfg-improve-cases"]', "#factory-improve-note", "#factory-improve-using", "#factory-improve-evaluate", "#factory-improve-btn",
      "#factory-proposals summary", ".factory-change", "[data-comparison] .factory-matrix-wrap", "#fprop-imp-1-decline", "#fprop-imp-1-release"],
    share: ['input[name="fcfg-share-peers"]', 'input[name="fcfg-share-versions"]', "#factory-unpublish-btn", "#factory-publish-btn"],
  };
  const tabs = Object.keys(fields);
  assert.deepEqual(dialog.querySelectorAll("[role=tab]").map((tab) => tab.dataset.tab), tabs);
  for (const [i, tab] of tabs.entries()) {
    if (i) await key("ArrowRight");
    const selected = $(`#ftab-${tab}`);
    const panel = $(`#fpanel-${tab}`);
    focusIs(selected);
    assert.equal(selected.getAttribute("aria-selected"), "true");
    assert.equal(selected.getAttribute("aria-controls"), panel.id);
    assert.equal(panel.getAttribute("aria-labelledby"), selected.id);
    assert.equal(dialog.querySelectorAll("[role=tab][aria-selected=true]").length, 1);
    assert.deepEqual(dialog.querySelectorAll("[role=tabpanel]:not([hidden])"), [panel]);
    assert.deepEqual(stops(dialog.querySelector("[role=tablist]")), [selected]);
    if (tab === "reports") panel.querySelector(".factory-failing details").open = true;
    if (tab === "overview") panel.querySelector(".factory-history-box").open = true;
    if (tab === "releases") {
      const details = panel.querySelector('[data-version="1.0.0"] details');
      details.open = true;
      await fire(details, "toggle");
      assert.match(details.textContent, /Changed instructions/);
      panel.querySelector(".factory-own-answer details").open = true;
      await new Promise((resolve) => setTimeout(resolve, 0));
      assert.ok($("#factory-work-activity"), "the release's work is shown");
    }
    inOrder(dialog, "#factory-agent-close", selected, panel, ...fields[tab]);
    audit(dialog);
    if (tab === "releases") {
      // A count's records, shown under the counts, are audited too, and so is the measured picker.
      await fire($('[aria-label="Production work"] button'), "click");
      focusIs($("#factory-work-evidence-h"));
      const [entered, measured] = $("#factory-base-form").querySelectorAll('input[name="factory-base-how"]');
      entered.checked = false;
      measured.checked = true;
      await fire(measured, "change");
      inOrder(dialog, "#factory-work-evidence li button", "#factory-base-skill", "#factory-base-pick input", "#factory-base-pick button", "#factory-base-save");
      audit(dialog);
    }
    if (tab === "overview") {
      await fire($("#factory-check-btn"), "click");
      assert.equal($("#factory-check-result").getAttribute("role"), "status");
      audit(dialog);
      const deprecate = $("#factory-deprecate-btn");
      await fire(deprecate, "click");
      focusIs($("#factory-replacement"));
      const life = $("#factory-life-form");
      const cancel = life.querySelectorAll("button").find((b) => name(b) === "Cancel");
      inOrder(life, "#factory-replacement", "#factory-deprecate-reason", cancel, ".primary");
      audit(dialog);
      await fire(cancel, "click");
      focusIs(deprecate);
      const retire = $("#factory-retire-btn");
      await fire(retire, "click");
      focusIs($("#factory-retire-reason"));
      const retireCancel = life.querySelectorAll("button").find((b) => name(b) === "Cancel");
      inOrder(life, "#factory-retire-reason", "#factory-retire-purge", retireCancel, ".danger");
      audit(dialog);
      await fire(retireCancel, "click");
      focusIs(retire);
    }
    if (tab === "blueprint") {
      await fire($("#fcfg-add-cand"), "click");
      const row = $("#fcfg-cands").children.at(-1);
      focusIs(row.querySelector("select"));
      await key("Escape");
      assert.ok(dialog.open && $("#confirm-dialog").open, "adding a row without typing is still an edit");
      await fire($("#confirm-cancel"), "click");
      focusIs(row.querySelector("select"));
      await fire(row.querySelector("button"), "click");
      focusIs($("#fcfg-cands select"));
      const formMode = $('#factory-edit-mode [data-mode=form]');
      const jsonMode = $('#factory-edit-mode [data-mode=json]');
      formMode.focus();
      await key("ArrowRight");
      focusIs(jsonMode);
      assert.equal(jsonMode.getAttribute("aria-checked"), "true");
      assert.deepEqual(stops($("#factory-edit-mode")), [jsonMode]);
      inOrder(panel, jsonMode, "#factory-json", "#factory-save");
      assert.ok(!stops(panel).includes($("#fcfg-title")));
      audit(dialog);
      await key("ArrowLeft");
      focusIs(formMode);
    }
    if (tab === "evaluate") {
      F.factoryState.agent.evaluations.unshift({ ...failed, id: "ev-3", state: "running", running: true, done: 1, total: 5 });
      F.renderFactoryEvaluate();
      audit(dialog);
      const cancel = $("#factory-cancel");
      cancel.focus();
      const cancelling = fire(cancel, "click");
      focusIs($("#confirm-cancel"));
      assert.ok($("#confirm-ok").matches(".btn.danger-fill"));
      inOrder($("#confirm-dialog"), "#confirm-cancel", "#confirm-ok");
      audit($("#confirm-dialog"));
      await fire($("#confirm-cancel"), "click");
      await cancelling;
      focusIs(cancel);
      F.factoryState.agent.evaluations.shift();
      F.renderFactoryEvaluate();
    }
    if (tab === "drift") {
      // Its budget impact first; Cancel and Turn on, then back where it was.
      const show = $("#factory-monitoring-show");
      await fire(show, "click");
      focusIs($("#factory-monitoring-on"));
      inOrder(panel, "#factory-monitoring-cancel", "#factory-monitoring-on", "#factory-watch-when");
      audit(dialog);
      await fire($("#factory-monitoring-cancel"), "click");
      focusIs($("#factory-monitoring-show"));
    }
    if (tab === "improve") {
      const decline = $("#fprop-imp-1-decline");
      await fire(decline, "click");
      focusIs($("#fprop-imp-1-note"));
      inOrder(panel, "#fprop-imp-1-note", "#fprop-imp-1-cancel", "#fprop-imp-1-confirm");
      assert.equal($("#fprop-imp-1-error").getAttribute("role"), "alert");
      audit(dialog);
      await fire($("#fprop-imp-1-cancel"), "click");
      focusIs($("#fprop-imp-1-decline"));
    }
    selected.focus();
  }
  await key("Home");
  focusIs($("#ftab-overview"));
  await key("End");
  focusIs($("#ftab-share"));
  await key("ArrowRight");
  focusIs($("#ftab-overview"));
  await key("ArrowLeft");
  focusIs($("#ftab-share"));

  await F.loadFactory(); // The original opener is now a new node in the same row.
  await key("Home");
  await key("ArrowRight");
  focusIs($("#ftab-blueprint"));
  const title = $("#fcfg-title");
  title.focus();
  title.value = "Revised title";
  await fire(title, "input");
  await fire($('#factory-edit-mode [data-mode=json]'), "click");
  await key("Escape");
  assert.ok(dialog.open && $("#confirm-dialog").open, "Configure's dynamically built form is guarded");
  focusIs($("#confirm-cancel"));
  await fire($("#confirm-cancel"), "click");
  assert.ok(!$("#factory-form-box").hidden, "Keep editing reveals the field even after switching modes");
  focusIs(title);
  assert.equal(title.value, "Revised title");
  await fire($('#factory-edit-mode [data-mode=json]'), "click");
  const json = $("#factory-json");
  const error = $("#factory-save-error");
  json.value = "[1 2]";
  await fire(json, "input");
  await fire($("#factory-save"), "click");
  focusIs(json);
  assert.match(error.textContent, /^This isn't JSON: .+/);
  assert.equal(json.getAttribute("aria-invalid"), "true");
  assert.ok(ref(json, "aria-describedby").includes(error));
  json.value = "[1,";
  await fire(json, "input");
  assert.equal(json.getAttribute("aria-invalid"), "true");
  assert.ok(ref(json, "aria-describedby").includes(error));
  json.value = "{}";
  await fire(json, "input");
  assert.equal(json.getAttribute("aria-invalid"), null);
  assert.deepEqual(ref(json, "aria-describedby"), [$("#factory-json-hint")]);
  assert.equal(error.textContent, "");
  await fire($("#factory-agent-close"), "click");
  focusIs($("#confirm-cancel"));
  await fire($("#confirm-cancel"), "click");
  focusIs(json);
  await key("Escape");
  $("#confirm-dialog").returnValue = "ok";
  $("#confirm-dialog").close();
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(!dialog.open);
  const redrawn = $("#factory-list button");
  assert.notEqual(redrawn, opener);
  focusIs(redrawn);
  const imported = agentWith({ state: "imported", has_draft: false, imported_version: "1.0.0", blueprint: draft.blueprint,
    imported: { publisher: "reviewer", publisher_id: "peer-reviewer", versions: [{ version: "1.0.0", at, state: "imported" }] } });
  open(imported, null, answers);
  await fire(redrawn, "click");
  for (const [i, tab] of tabs.entries()) {
    if (i) await key("ArrowRight");
    focusIs($(`#ftab-${tab}`));
    audit(dialog);
  }
  inOrder($("#fpanel-share"), "#factory-import-evaluate");
  listed.length = 0;
  await F.loadFactory();
  await fire($("#factory-agent-close"), "click");
  assert.ok(!dialog.open);
  focusIs(newAgent);
  audit(card);

  console.log("ok: factory controls, roles, keyboard focus and AA text contrast in both themes");
};
