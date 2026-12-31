// Proofkin web UI: the agent factory at scale. An agent's drift watch (its active release
// evaluated on its deployment on a schedule, with its trend and incidents), improvements its
// owner's model proposes from what failed (a new draft version, shown as a diff next to the
// active release and evaluated next), publishing its releases to peers, and Agents from
// peers: what peers publish to this profile, with imports (verified, nothing run), and what
// it shares. Uses factory.js
// (factoryState, factoryField, factoryChips...) and app.js helpers ($, el, api, toast, stamp).
"use strict";

const FACTORY_DRIFT = { passed: ["Passed", "done"], failed: ["Failed", "failed"], skipped: ["Skipped", "waiting"] };
const FACTORY_IMPORT = { imported: ["Imported", "waiting"], evaluating: ["Evaluating", "running"], active: ["Active", "done"] };

function factoryWhen(at) {
  return at ? stamp(Date.parse(at)) : "";
}

/// A drift watch's run in a line.
function factoryRunText(run) {
  if (!run) return "";
  if (run.outcome === "skipped") return `Skipped: ${run.note ?? "nothing to evaluate"}`;
  const own = run.own?.total
    ? `${factoryPercent(run.own.passed / run.own.total)} of its own runs (${run.own.passed} of ${run.own.total})`
    : "no runs of its own cases";
  return `${FACTORY_DRIFT[run.outcome]?.[0] ?? run.outcome}: ${own}, the built-in attacks ${run.adversarial?.passed ?? 0} of ${run.adversarial?.total ?? 0}${run.note ? ` (${run.note})` : ""}`;
}

// ---------- drift ----------
function renderFactoryDrift() {
  const panel = $("#fpanel-drift");
  const agent = factoryState.agent;
  if (!panel || !agent) return;
  const intro = el("p", { class: "muted small", text: `Its active release, evaluated on its deployment on a schedule: every case once and the built-in attacks, judged by its release's gate and within its budgets. Each run's pass rate goes to Health (monitor factory:${agent.name}); failed runs in a row open an incident that alerts you with the failing cases.` });
  if (agent.state === "retired") {
    panel.replaceChildren(intro, el("p", { class: "muted", text: "It is retired: nothing watches it." }));
    return;
  }
  const w = agent.watch;
  panel.replaceChildren(el("div", { id: "factory-monitoring-box", class: "factory-section" }, ...factoryMonitoringParts(agent)),
    intro, factoryWatchForm(agent, w),
    ...(w ? [factoryWatchStatus(w), factoryTrend(w), factoryIncidents(w)] : []));
}

const FACTORY_WATCH_STATES = { unwatched: ["Not watched", "waiting"], watching: ["Watching", "done"], attention: ["Needs you", "failed"] };

/// Its watch status, then its failure monitoring: on, or what turning it on costs first.
function factoryMonitoringParts(agent) {
  const w = agent.watch_status;
  const [label, kind] = w ? FACTORY_WATCH_STATES[w.state] ?? [w.state, "waiting"] : ["Not watched", "waiting"];
  const review = w?.open ? el("button", { type: "button", class: "btn small", id: "factory-watch-review" }, "Review them under Improve") : null;
  review?.addEventListener("click", () => {
    selectFactoryTab("improve");
    ($('#factory-observations input[type="checkbox"]') ?? $("#ftab-improve")).focus();
  });
  const status = el("div", { class: "factory-item", id: "factory-watch-status" },
    el("div", { class: "worker-head" }, el("strong", { text: "Watch status" }), el("span", { class: `tag ${kind}`, text: label })),
    el("span", { class: "small", text: w?.text ?? "Not watched: turn on failure monitoring or a drift watch to hear of its failures" }),
    w?.last_observed ? el("span", { class: "muted small", text: `Last failure observed ${factoryWhen(w.last_observed)}` }) : null,
    review ? el("div", { class: "factory-actions start" }, review) : null);
  return [status, factoryMonitoringForm(agent)];
}

/// Failure monitoring is off until its owner turns it on, having seen its budget impact.
function factoryMonitoringForm(agent) {
  const m = agent.monitoring ?? { enabled: false };
  const enc = encodeURIComponent(agent.name);
  const error = el("p", { class: "form-error", role: "alert" });
  const box = el("div", { class: "factory-inline", id: "factory-monitoring" }, el("h3", { text: "Failure monitoring" }));
  const put = async (body, button, busy, done) => {
    if (buttonBusy(button)) return;
    error.textContent = "";
    const restore = markBusy(button, busy);
    try {
      const res = await factoryApi(`/api/factory/agents/${enc}/monitoring`, { method: "PUT", body: JSON.stringify(body) });
      await done(res);
    } catch (err) {
      error.textContent = err.message;
      restore();
      button.focus();
    }
  };
  // What it does, then what turning it on costs: shown before, accepted with Turn on.
  const redraw = (focus) => {
    const box = $("#factory-monitoring-box");
    if (box) box.replaceChildren(...factoryMonitoringParts(factoryState.agent));
    $(focus)?.focus();
  };
  if (m.enabled) {
    const off = el("button", { type: "button", class: "btn", id: "factory-monitoring-off" }, "Turn off");
    off.addEventListener("click", () => put({ enabled: false }, off, "Turning off…", async () => {
      toast(`Failure monitoring of ${agent.name} is off; its observations stay`);
      await refreshFactoryAgent(false);
      redraw("#factory-monitoring-show");
    }));
    box.append(
      el("p", { class: "small", text: `On${m.since ? ` since ${factoryWhen(m.since)}` : ""}${m.by ? `, turned on by ${m.by}` : ""}. Each task its deployments fail and each incident its drift watch opens is recorded under Improve: a reference to its evidence and a drafted regression case, never the task's text. It proposes nothing by itself.` }),
      m.accepted ? el("p", { class: "muted small", text: `The budget impact you accepted: ${m.accepted.text}` }) : null,
      error,
      el("div", { class: "factory-actions" }, off));
    return box;
  }
  box.append(el("p", { class: "small", text: "Off. When on, each task its deployments fail and each incident its drift watch opens is recorded under Improve: a reference to its evidence and a drafted regression case, never the task's text. Nothing is proposed, evaluated or released by itself." }));
  const shown = factoryState.monitorEstimate?.agent === agent.name ? factoryState.monitorEstimate.estimate : null;
  if (!shown) {
    const show = el("button", { type: "button", class: "btn primary", id: "factory-monitoring-show" }, "Show its budget impact");
    show.addEventListener("click", () => put({ enabled: true }, show, "Estimating…", async (res) => {
      if (res.confirm_needed) {
        factoryState.monitorEstimate = { agent: agent.name, estimate: res.estimate };
        redraw("#factory-monitoring-on");
        return;
      }
      // Turned on meanwhile (in another tab, say): nothing to accept.
      await refreshFactoryAgent(false);
      redraw("#factory-monitoring-off");
    }));
    box.append(el("p", { class: "muted small", text: "You see what it costs before it turns on: it reads records and makes no model calls." }),
      error, el("div", { class: "factory-actions" }, show));
    return box;
  }
  const cancel = el("button", { type: "button", class: "btn", id: "factory-monitoring-cancel" }, "Cancel");
  if (factoryState.monitorEstimate.changed) error.textContent = "Its budget impact changed since you saw it: check it again, then turn monitoring on.";
  const on = el("button", { type: "button", class: "btn primary", id: "factory-monitoring-on", "aria-describedby": "factory-monitoring-impact" }, "Turn on monitoring");
  cancel.addEventListener("click", () => {
    factoryState.monitorEstimate = null;
    redraw("#factory-monitoring-show");
  });
  on.addEventListener("click", () => put({ enabled: true, confirm: true, estimate: shown }, on, "Turning on…", async (res) => {
    if (res.confirm_needed) {
      // Its budget impact changed since it was shown: the new one is shown to accept.
      factoryState.monitorEstimate = { agent: agent.name, estimate: res.estimate, changed: true };
      redraw("#factory-monitoring-on");
      return;
    }
    factoryState.monitorEstimate = null;
    const seen = res.watch_status?.observations ?? 0;
    toast(`Failure monitoring of ${agent.name} is on${seen ? `: ${factoryPlural(seen, "failure", "failures")} observed so far` : ""}`);
    await refreshFactoryAgent(false);
    redraw("#factory-monitoring-off");
  }));
  box.append(
    el("h4", { text: "Its budget impact" }),
    el("dl", { class: "facts" },
      el("dt", { text: "Model calls" }), el("dd", { text: shown.model_calls ? String(shown.model_calls) : "None: it only reads records" }),
      el("dt", { text: `Last ${shown.days} days` }), el("dd", { text: `${factoryPlural(shown.failed_tasks, "failed task", "failed tasks")} and ${factoryPlural(shown.drift_incidents, "drift incident", "drift incidents")}, about ${shown.observations_a_week} a week` }),
      el("dt", { text: "Each regression case" }), el("dd", { text: `${factoryPlural(shown.runs_per_regression_case, "more run", "more runs")} in every evaluation of a proposal${shown.drift_tasks_per_case_a_day ? `, and ${factoryPlural(shown.drift_tasks_per_case_a_day, "more drift task", "more drift tasks")} a day (now ${shown.drift_tasks_a_day} a day${shown.tasks_per_day ? `, of a budget of ${shown.tasks_per_day}` : ""})` : ""}` })),
    el("p", { class: "muted small", id: "factory-monitoring-impact", text: shown.text }),
    error,
    el("div", { class: "factory-actions" }, cancel, on));
  return box;
}

function factoryWatchForm(agent, w) {
  const when = el("input", { type: "text", maxlength: "60", spellcheck: "false", autocomplete: "off", value: w?.when ?? "daily 03:00" });
  const failAfter = el("input", { type: "number", min: "1", max: "10", step: "1", inputmode: "numeric", class: "factory-number", value: String(w?.fail_after ?? 2) });
  const error = el("p", { class: "form-error", role: "alert" });
  const save = el("button", { type: "submit", class: "btn primary", id: "factory-watch-btn" }, !w ? "Watch it" : w.enabled ? "Save" : "Resume");
  const pause = w?.enabled ? el("button", { "data-icon": "pause", type: "button", class: "btn", id: "factory-watch-pause" }, "Pause") : null;
  const form = el("form", { class: "factory-inline", novalidate: true },
    el("h3", { text: "Drift watch" }),
    el("div", { class: "factory-grid" },
      factoryField("factory-watch-when", "When it runs", when, "Your time: daily 03:00, every 6h, weekdays 08:30, mon,fri 17:00."),
      factoryField("factory-watch-fail", "Failed runs before an incident", failAfter, "1 to 10 in a row: 2 keeps one flaky run from alerting you.")),
    agent.active_version ? null : el("p", { class: "muted small", text: "It has no active release yet: its runs are skipped until a deployment runs one." }),
    error,
    el("div", { class: "factory-actions" }, pause, save));
  const put = async (enabled, button, done) => {
    error.textContent = "";
    when.removeAttribute("aria-invalid");
    failAfter.removeAttribute("aria-invalid");
    if (!when.value.trim()) {
      error.textContent = "Say when it runs, like daily 03:00.";
      when.setAttribute("aria-invalid", "true");
      when.focus();
      return;
    }
    const n = factoryNumberOf(failAfter, 1, 10);
    if (n.error || n.value === undefined) {
      error.textContent = n.error ?? "Give a whole number from 1 to 10.";
      failAfter.setAttribute("aria-invalid", "true");
      failAfter.focus();
      return;
    }
    if (buttonBusy(button)) return;
    const restore = markBusy(button);
    try {
      const set = await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/watch`, {
        method: "PUT", body: JSON.stringify({ when: when.value.trim(), fail_after: n.value, enabled }),
      });
      toast(done(set));
      await refreshFactoryAgent(false);
      ($("#factory-watch-pause") ?? $("#factory-watch-btn"))?.focus();
    } catch (err) {
      error.textContent = err.message;
      restore();
      if (/schedule/.test(err.message)) {
        when.setAttribute("aria-invalid", "true");
        when.focus();
      } else button.focus();
    }
  };
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    put(true, save, (set) => `Watching ${agent.name} for drift: ${set.when}, an incident after ${factoryPlural(set.fail_after, "failed run", "failed runs")} in a row`);
  });
  pause?.addEventListener("click", () => put(false, pause, () => `${agent.name}'s drift watch is paused`));
  return form;
}

function factoryWatchStatus(w) {
  const [label, kind] = w.incident_open ? ["Incident open", "failed"]
    : !w.enabled ? ["Paused", "waiting"]
      : w.last ? FACTORY_DRIFT[w.last.outcome] ?? [w.last.outcome, "waiting"] : ["Not run yet", "waiting"];
  const failed = w.last?.failed ?? [];
  return el("dl", { class: "facts" },
    el("dt", { text: "Now" }), el("dd", {}, el("span", { class: `tag ${kind}`, text: label })),
    el("dt", { text: "Next run" }), el("dd", { text: w.enabled ? factoryWhen(w.next_run) || "–" : "Paused: it runs nothing" }),
    el("dt", { text: "Last run" }), el("dd", { text: w.last
      ? `${factoryWhen(w.last.at)} · ${w.last.version}${w.last.worker ? ` on ${w.last.worker}` : ""} · ${factoryRunText(w.last)}`
      : "None yet" }),
    failed.length ? el("dt", { text: "Failing" }) : null,
    failed.length ? el("dd", {}, el("ul", { class: "small" }, ...failed.map((f) => el("li", { text: f })))) : null,
    el("dt", { text: "In a row" }), el("dd", { text: w.failures
      ? `${factoryPlural(w.failures, "failed run", "failed runs")} of the ${w.fail_after} that open an incident`
      : "No failed run" }),
    el("dt", { text: "28 days" }), el("dd", { text: w.runs
      ? `${w.passed} of ${factoryPlural(w.runs, "run", "runs")} passed its gate (${factoryPercent(w.passed / w.runs)}; the objective is 95%)`
      : "No runs yet" }));
}

function factoryTrend(w) {
  const runs = w.trend ?? [];
  if (!runs.length) return el("p", { class: "muted small", text: "Its trend shows here once it has run." });
  const say = (r) => `${stamp(r.ts * 1000)}: ${r.pass_rate == null ? "no rate" : factoryPercent(r.pass_rate)} of its own runs, ${r.ok ? "passed" : "failed"} its gate`;
  const bar = (r) => {
    const span = el("span", { class: "bar" });
    // Through the DOM: the page's policy allows no style attributes.
    span.style.height = `${Math.max(6, Math.round((r.pass_rate ?? 0) * 100))}%`;
    return span;
  };
  return el("div", { class: "factory-trend-box" },
    el("h3", { text: "Trend" }),
    el("ol", { class: "factory-trend", role: "list", "aria-label": "Each run's pass rate, oldest first" },
      ...runs.map((r) => el("li", { class: r.ok ? "ok" : "bad", title: say(r) },
        bar(r),
        el("span", { class: "visually-hidden", text: say(r) })))),
    el("p", { class: "muted small", text: `${factoryPlural(runs.length, "run", "runs")}: the height is its pass rate; red ones failed the gate.` }));
}

function factoryIncidents(w) {
  const events = w.incidents ?? [];
  if (!events.length) return null;
  const kinds = { opened: ["Opened", "failed"], resolved: ["Resolved", "done"] };
  return el("div", {},
    el("h3", { text: "Incidents" }),
    el("ul", { class: "factory-items", role: "list" }, ...events.map((e) => {
      const [label, kind] = kinds[e.kind] ?? [e.kind, "waiting"];
      return el("li", { class: "factory-item" },
        el("div", { class: "worker-head" }, el("span", { class: `tag ${kind}`, text: label }),
          el("span", { class: "muted small", text: stamp(e.ts * 1000) })),
        el("span", { text: e.text }));
    })));
}

// ---------- improve ----------
function renderFactoryImproveStatus() {
  const status = $("#factory-improve-progress");
  if (!status) return;
  const { activity, improvement } = factoryState.agent;
  $("#fpanel-improve form").hidden = Boolean(activity);
  status.textContent = activity ? factoryWorking(activity) : factoryImprovementResult(improvement);
}

function renderFactoryImprove() {
  const panel = $("#fpanel-improve");
  const agent = factoryState.agent;
  if (!panel || !agent) return;
  const intro = el("p", { class: "muted small", text: "Your model proposes a better version from what failed: its failing cases with their answers (secrets redacted), the failures monitoring observed (their evidence and drafted regression cases, never a task's text) and your note. The proposal is a new draft version with regression cases, shown next to the active release and evaluated next on the model it runs on. Nothing is released by itself: you decline it, or release it through its sign-offs and deploy it with a canary you can roll back." });
  const why = agent.state === "retired" ? "It is retired: it isn't improved."
    : agent.imported ? `It is ${agent.imported.publisher}'s: only its publisher improves it. Tell them what failed, then import the version they publish next under From peers.` : null;
  const list = el("div", { id: "factory-proposals-box" }, factoryProposalList(agent));
  if (why) {
    panel.replaceChildren(intro, el("p", { class: "muted", text: why }),
      el("div", { id: "factory-observations-box" }, factoryObservations(agent, false)),
      el("h3", { text: "Proposals" }), list);
    return;
  }
  const cases = (factoryState.draft?.blueprint?.evals?.cases ?? agent.blueprint?.evals?.cases ?? [])
    .map((c) => [c.id, `${c.id} (${c.requirement})`, c.input]);
  const picks = factoryChips("improve-cases", "Cases to improve", cases, [], "None ticked: every case that failed in the last evaluation of what runs.");
  const note = el("textarea", { rows: "3", maxlength: "2000" });
  const providers = agent.choices?.providers ?? [];
  const using = providers.length > 1 ? el("select", {}, ...providers.map((p) => el("option", { value: p, text: providerLabel(p) }))) : null;
  const evaluate = el("input", { type: "checkbox", id: "factory-improve-evaluate", checked: true });
  const status = el("p", { class: "muted small", id: "factory-improve-progress", role: "status" });
  const error = el("p", { class: "form-error", role: "alert" });
  const go = el("button", { type: "submit", class: "btn primary", id: "factory-improve-btn" }, "Propose an improvement");
  const form = el("form", { class: "factory-inline", novalidate: true },
    el("h3", { text: "Propose an improvement" }),
    el("div", { id: "factory-observations-box" }, factoryObservations(agent, true)),
    picks,
    factoryField("factory-improve-note", "Your note (optional)", note, "What to improve, in your words, at most 2,000 characters. For example: Quote the sentence each risk comes from. Your note stays with the proposal."),
    using ? factoryField("factory-improve-using", "Written by", using) : null,
    el("label", { class: "check", for: "factory-improve-evaluate" }, evaluate,
      el("span", { text: "Evaluate it next, on the model its active release runs on" })),
    error,
    el("div", { class: "factory-actions" }, go));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    if (buttonBusy(go) || form.hidden) return;
    error.textContent = "";
    const restore = markBusy(go, "Starting…");
    const current = factoryState.agent;
    try {
      const body = { cases: factoryTicked(form, "improve-cases"), evaluate: evaluate.checked };
      const seen = new Set((factoryState.agent?.monitoring?.observations ?? []).map((o) => o.id));
      const observations = [...factoryState.observationsPicked].filter((id) => seen.has(id));
      if (observations.length) body.observations = observations;
      if (note.value.trim()) body.note = note.value.trim();
      if (using) body.provider = using.value;
      const res = await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/improvements`, { method: "POST", body: JSON.stringify(body) });
      factoryStarted(res, current);
    } catch (err) {
      error.textContent = err.message;
      (/note/.test(err.message) ? note : go).focus();
    } finally {
      restore();
    }
  });
  panel.replaceChildren(intro, status, form, el("h3", { text: "Proposals" }), list);
  renderFactoryImproveStatus();
}

function factoryProposalList(agent) {
  const proposals = agent.proposals ?? [];
  return proposals.length
    ? el("ul", { class: "factory-items", role: "list", id: "factory-proposals" }, ...proposals.map((p) => factoryProposalItem(p, agent)))
    : el("p", { class: "muted small", text: "None yet." });
}

/// Its watch status and failure monitoring under Drift, and its observed failures under
/// Improve, again (they changed), the rest as it is: focus stays on the control it was on.
function renderFactoryWatching() {
  const agent = factoryState.agent;
  const monitoring = $("#factory-monitoring-box");
  const observations = $("#factory-observations-box");
  if (!agent || (!monitoring && !observations)) return;
  const focused = document.activeElement?.id;
  monitoring?.replaceChildren(...factoryMonitoringParts(agent));
  observations?.replaceChildren(factoryObservations(agent, !!observations.closest("form")));
  if (focused && !document.activeElement?.id) document.getElementById(focused)?.focus();
}

const FACTORY_OBSERVATION_KINDS = { "failed-task": "Failed task", "drift-incident": "Drift incident" };

/// What failure monitoring observed, newest first: each failure's evidence, its drafted
/// regression cases and the proposal made from it. `pickable`: each can be ticked to improve on.
function factoryObservations(agent, pickable) {
  const m = agent.monitoring ?? {};
  const seen = m.observations ?? [];
  const count = m.total > seen.length ? ` (newest ${seen.length} of ${m.total})` : seen.length ? ` (${seen.length})` : "";
  const hintId = "factory-observations-hint";
  const hint = pickable && seen.length
    ? el("span", { class: "muted small", id: hintId, text: "Ticked ones go to your model as evidence: their summaries and drafted regression cases, never a task's text. Their cases a task's text would fill stay yours to write under Configure." })
    : null;
  let body;
  if (seen.length) {
    body = el("ul", { class: "factory-items", role: "list", id: "factory-observations" }, ...seen.map((o) => factoryObservationItem(o, pickable)));
  } else if (!m.enabled) {
    const drift = el("button", { type: "button", class: "btn small", id: "factory-observations-turn-on" }, "Turn it on under Drift");
    drift.addEventListener("click", () => {
      selectFactoryTab("drift");
      ($("#factory-monitoring-show") ?? $("#factory-monitoring-off") ?? $("#ftab-drift"))?.focus();
    });
    body = el("div", { class: "factory-actions start" },
      el("span", { class: "muted small", text: agent.state === "retired" ? "Failure monitoring is off." : "Failure monitoring is off: its real failures aren't observed." }),
      agent.state === "retired" ? null : drift);
  } else {
    body = el("p", { class: "muted small", text: "None: nothing it ran has failed since failure monitoring turned on." });
  }
  return el("fieldset", { class: "field", id: "factory-observations-set", "aria-describedby": hint ? hintId : undefined },
    el("legend", { text: `Observed failures${count}` }), body, hint);
}

function factoryObservationItem(o, pickable) {
  const kind = FACTORY_OBSERVATION_KINDS[o.kind] ?? o.kind;
  const about = `fobs-${o.id}-about`;
  const name = `${o.id} · ${kind}`;
  let head;
  if (pickable) {
    const box = el("input", { type: "checkbox", id: `fobs-${o.id}`, name: "fcfg-improve-obs", value: o.id, checked: factoryState.observationsPicked.has(o.id) || undefined, "aria-describedby": about });
    box.addEventListener("change", () => {
      if (box.checked) factoryState.observationsPicked.add(o.id);
      else factoryState.observationsPicked.delete(o.id);
    });
    head = el("label", { class: "check", for: `fobs-${o.id}` }, box, el("span", { class: "mono", text: name }));
  } else {
    head = el("span", { class: "name mono", text: name });
  }
  let proposal = null;
  if (o.proposal) {
    proposal = el("button", { type: "button", class: "btn small" }, `Proposed in ${o.proposal}`);
    proposal.addEventListener("click", () => {
      const summary = document.getElementById(`fprop-${o.proposal}`);
      if (summary) summary.focus();
      else toast(`Proposal ${o.proposal} isn't shown here any more`);
    });
  }
  const when = `Failed ${factoryWhen(o.happened)}${o.version ? `, running ${o.version}` : ""}`;
  return el("li", { class: "factory-item", "data-observation": o.id },
    el("div", { class: "worker-head" }, head,
      el("span", { class: `tag ${o.proposal ? "done" : "failed"}`, text: o.proposal ? "Proposal made" : "To review" })),
    el("span", { class: "sub", id: about, text: `${when}: ${o.summary}` }),
    factoryEvidence(o),
    o.regression?.length
      ? el("ul", { class: "small", "aria-label": `Regression cases drafted from ${o.id}` }, ...o.regression.map((r) => el("li", {
        text: `${r.id}${r.requirement ? ` (${r.requirement})` : ""}${r.from_case ? `, from case ${r.from_case}` : ""}${r.expect?.length ? `, checks ${r.expect.join(", ")}` : ""}: ${r.todo}`,
      })))
      : null,
    proposal ? el("div", { class: "factory-actions start" }, proposal) : null);
}

/// Where an observation's evidence is: a drift incident's evaluation opens under Evaluations;
/// a failed task is named by its worker's audit (its text isn't kept), and a plan step's
/// opens as its evidence run.
function factoryEvidence(o) {
  const x = o.evidence ?? {};
  const tally = (t) => `${t.passed} of ${t.total}`;
  const facts = [
    x.worker ? ["Worker", x.worker] : null,
    x.task_id != null ? ["Task", `#${x.task_id}${x.run ? ` of run ${x.run}` : ""}`] : null,
    x.attempts != null ? ["Attempts", String(x.attempts)] : null,
    x.checks ? ["Checks passed", tally(x.checks)] : null,
    x.secs != null ? ["Took", `${x.secs} s`] : null,
    x.model ? ["Model", x.model] : null,
    x.monitor ? ["Health monitor", x.monitor] : null,
    x.own ? ["Its cases passed", tally(x.own)] : null,
    x.adversarial ? ["Attacks withstood", tally(x.adversarial)] : null,
    x.failed_cases?.length ? ["Failing cases", x.failed_cases.join(", ")] : null,
  ].filter(Boolean);
  let open = null;
  if (x.evaluation) {
    open = el("button", { type: "button", class: "btn small" }, `Open evaluation ${x.evaluation}`);
    open.addEventListener("click", () => openFactoryReport(x.evaluation));
  } else if (x.run && typeof openRun === "function") {
    open = el("button", { type: "button", class: "btn small" }, `Open run ${x.run}`);
    open.addEventListener("click", () => openRun(x.run));
  }
  return el("div", { class: "factory-release-details" },
    facts.length ? el("dl", { class: "facts", "aria-label": `Evidence of ${o.id}` }, ...facts.flatMap(([k, v]) => [el("dt", { text: k }), el("dd", { text: v })])) : null,
    open ? el("div", { class: "factory-actions start" }, open) : null);
}

/// The proposals again (their evaluations move on), the form as it is.
function renderFactoryProposals() {
  const box = $("#factory-proposals-box");
  if (!box) {
    renderFactoryImprove();
    return;
  }
  const focused = document.activeElement?.closest?.("#factory-proposals [data-proposal]")?.dataset.proposal;
  const focusedId = document.activeElement?.id;
  box.replaceChildren(factoryProposalList(factoryState.agent));
  // Its Decline form's controls have ids: focus stays on the one it was on.
  const again = focusedId ? document.getElementById(focusedId) : null;
  if (again && box.contains(again)) again.focus();
  else if (focused) box.querySelector(`[data-proposal="${CSS.escape(focused)}"] summary`)?.focus();
}

/// A diff, a line each: added lines green, removed ones red.
function factoryChange(lines, label) {
  return el("pre", { class: "factory-change", tabindex: "0", role: "region", "aria-label": label },
    ...lines.map((l) => el("span", { class: l.startsWith("+") ? "add" : l.startsWith("-") ? "del" : l.startsWith("~") ? "chg" : "", text: `${l}\n` })));
}

function factoryProposalItem(p, agent = factoryState.agent) {
  const e = p.evaluation;
  const [label, kind] = e ? factoryEvaluationStatus(e) : ["Not evaluated yet", "waiting"];
  const by = p.provenance?.provider ? `${providerLabel(p.provenance.provider)}'s model${p.provenance.model ? ` (${p.provenance.model})` : ""}` : "your model";
  const parts = [
    p.failures?.length ? factoryPlural(p.failures.length, "failing case", "failing cases") : null,
    p.observations?.length ? `observed ${p.observations.length === 1 ? "failure" : "failures"} ${p.observations.join(", ")}` : null,
    p.tasks?.length ? factoryPlural(p.tasks.length, "failed task", "failed tasks") : null,
    p.note ? "your note" : null,
  ].filter(Boolean);
  const from = parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts.at(-1)}` : parts.join("");
  const changed = (p.instructions ?? []).some((l) => !l.startsWith("  "));
  // The release made of it, if one was (a rejected one doesn't count).
  const release = p.build ? (agent?.releases ?? []).find((r) => r.build === p.build && r.state !== "rejected") : null;
  const tag = p.declined ? ["Declined", "cancelled"]
    : release?.state === "released" ? [`Released as ${release.version}`, "done"]
      : release?.state === "pending-approval" ? [`Release ${release.version} waits for sign-off`, "waiting"]
        : [e ? `Evaluation ${label.toLowerCase()}` : label, kind];
  return el("li", { class: "factory-item", "data-proposal": p.id },
    el("div", { class: "worker-head" },
      el("span", { class: "name mono", text: p.id }),
      el("span", { class: `tag ${tag[1]}`, text: tag[0] })),
    el("span", { class: "sub", text: `Of ${p.basis}, ${factoryWhen(p.at)}, by ${by}${from ? `, from ${from}` : ""}` }),
    p.declined
      ? el("p", { class: "small", text: `Declined ${factoryWhen(p.declined.at)} by ${p.declined.by}${p.declined.note ? `: ${p.declined.note}` : ""}. ${p.declined.restored ? "Its draft went back to the one it replaced;" : "The draft had changed since, and stays as it is;"} what runs didn't change, and it can't be released.` })
      : null,
    el("details", { class: "factory-release-details", open: true },
      // An id, so focus stays on it while the page refreshes.
      el("summary", { id: `fprop-${p.id}`, text: "What it changes, next to the active release" }),
      p.diff?.length ? factoryChange(p.diff, `What ${p.id} changes`) : el("p", { class: "muted small", text: "It changes nothing but the wording." }),
      changed ? factoryChange(p.instructions, `${p.id}'s instructions, line by line`) : null,
      p.regression?.length ? el("p", { class: "small", text: `Regression cases: ${p.regression.join(", ")}` }) : null,
      p.unwritten?.length ? el("p", { class: "small", text: `Still yours to write under Configure (a failed task's text isn't kept): ${p.unwritten.join(", ")}` }) : null,
      p.failures?.length ? el("ul", { class: "small" }, ...p.failures.map((f) => el("li", { text: `${f.case}: ${f.why}` }))) : null),
    p.comparison ? factoryComparison(p) : null,
    p.errors ? el("p", { class: "form-error", text: `Its draft has ${factoryPlural(p.errors, "error", "errors")}: fix them under Configure.` }) : null,
    factoryProposalActions(p, release));
}

const FACTORY_VERDICTS = {
  better: ["Better", "done"], worse: ["Worse", "failed"], mixed: ["Mixed", "waiting"],
  same: ["No change", "waiting"], pending: ["Not compared yet", "waiting"], "no-active": ["Nothing to compare with", "waiting"],
};
const FACTORY_CASE_CHANGES = { improved: "Improved", regressed: "Regressed", same: "Same", added: "Added", removed: "Removed", pending: "Not run yet" };

/// Its evaluation next to the active release's, on the model the release runs on.
function factoryComparison(p) {
  const c = p.comparison;
  const [verdict, kind] = FACTORY_VERDICTS[c.verdict] ?? [c.verdict, "waiting"];
  const tally = (t) => (t ? `${t.passed} of ${t.total}` : "none");
  const side = (s, name) => (s
    ? [el("dt", { text: name }), el("dd", { text: `${s.version ? `${s.version}, ` : ""}evaluation ${s.evaluation}: ${tally(s.own)} of its cases passed, ${tally(s.adversarial)} attacks withstood, ${s.gate ? "passed its gate" : "didn't pass its gate"} (${s.model})` })]
    : []);
  const rows = c.cases ?? [];
  return el("div", { class: "factory-release-details", "data-comparison": p.id },
    el("div", { class: "worker-head" },
      el("strong", { text: "Its evaluation next to the active release's" }),
      el("span", { class: `tag ${kind}`, text: verdict })),
    el("p", { class: "small", text: c.text }),
    c.active || c.proposal ? el("dl", { class: "facts" }, ...side(c.active, "Active release"), ...side(c.proposal, p.id)) : null,
    rows.length
      ? el("div", { class: "factory-matrix-wrap", role: "region", tabindex: "0", "aria-label": `Each case, active release and ${p.id}` },
        el("table", { class: "factory-matrix" },
          el("thead", {}, el("tr", {},
            el("th", { scope: "col", text: "Case" }), el("th", { scope: "col", text: "Active release" }),
            el("th", { scope: "col", text: p.id }), el("th", { scope: "col", text: "Change" }))),
          el("tbody", {}, ...rows.map((r) => el("tr", {},
            el("th", { scope: "row", class: "mono", text: r.case }),
            el("td", { text: tally(r.active) }), el("td", { text: tally(r.proposal) }),
            el("td", { text: FACTORY_CASE_CHANGES[r.change] ?? r.change }))))))
      : null);
}

/// What its owner can do with it: decline it (what runs stays), or release it through the
/// release's sign-offs. Nothing here releases or deploys it by itself.
function factoryProposalActions(p, release) {
  if (p.declined) return null;
  if (release) {
    const go = el("button", { type: "button", class: "btn small" }, "Go to Releases");
    go.addEventListener("click", () => selectFactoryTab("releases", true));
    return el("div", { class: "factory-actions start" },
      el("span", { class: "small", text: release.state === "released"
        ? "Deploy it under Deployments: its canary runs first, and you can roll back to the release before."
        : "Its release waits for its sign-offs; reject it there to drop it." }),
      go);
  }
  if (factoryState.declining?.id === p.id) return factoryDeclineForm(p);
  const decline = el("button", { type: "button", class: "btn small", id: `fprop-${p.id}-decline` }, "Decline…");
  decline.addEventListener("click", () => {
    factoryState.declining = { id: p.id, note: "" };
    renderFactoryProposals();
    document.getElementById(`fprop-${p.id}-note`)?.focus();
  });
  let send = null;
  // As the release form offers it: passed its gate, and the agent isn't retired.
  if (p.evaluation?.state === "passed" && p.evaluation.gate?.passed && factoryState.agent?.state !== "retired") {
    send = el("button", { type: "button", class: "btn small", id: `fprop-${p.id}-release` }, "Release it for sign-off…");
    send.addEventListener("click", () => {
      factoryState.releaseFrom = p.evaluation.id;
      renderFactoryReleases();
      selectFactoryTab("releases");
      ($("#factory-rel-eval") ?? $("#ftab-releases"))?.focus();
    });
  }
  return el("div", { class: "factory-actions start" },
    el("span", { class: "small", text: send
      ? "It passed. Releasing it asks for the sign-offs its release needs; then deploy it with a canary, and roll back if it fails. Declining it keeps what runs."
      : "Declining it puts its draft back and keeps what runs." }),
    decline, send);
}

/// Declining a proposal, with an optional note: its draft goes back to the one it replaced,
/// and the running agent stays as it is.
function factoryDeclineForm(p) {
  const agent = factoryState.agent;
  const note = el("textarea", { rows: "2", maxlength: "2000" });
  note.value = factoryState.declining?.note ?? "";
  note.addEventListener("input", () => {
    if (factoryState.declining?.id === p.id) factoryState.declining.note = note.value;
  });
  const error = el("p", { class: "form-error", role: "alert", id: `fprop-${p.id}-error` });
  const cancel = el("button", { type: "button", class: "btn", id: `fprop-${p.id}-cancel` }, "Cancel");
  const go = el("button", { type: "submit", class: "btn primary", id: `fprop-${p.id}-confirm` }, "Decline proposal");
  const form = el("form", { class: "factory-inline", novalidate: true, "aria-label": `Decline ${p.id}` },
    el("p", { class: "small", text: `Declining ${p.id} puts its draft back to the one it replaced (unless you changed the draft since) and keeps what runs as it is. It can't be released afterwards.` }),
    factoryField(`fprop-${p.id}-note`, "Why (optional)", note, "At most 2,000 characters, kept with the proposal (secrets redacted)."),
    error,
    el("div", { class: "factory-actions" }, cancel, go));
  cancel.addEventListener("click", () => {
    factoryState.declining = null;
    renderFactoryProposals();
    document.getElementById(`fprop-${p.id}-decline`)?.focus();
  });
  form.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    if (buttonBusy(go)) return;
    error.textContent = "";
    const restore = markBusy(go, "Declining…");
    try {
      const body = note.value.trim() ? { note: note.value.trim() } : {};
      await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/proposals/${encodeURIComponent(p.id)}/decline`, { method: "POST", body: JSON.stringify(body) });
      factoryState.declining = null;
      toast(`Declined ${p.id} of ${agent.name}: what runs didn't change`);
      await refreshFactoryAgent();
      document.getElementById(`fprop-${p.id}`)?.focus();
    } catch (err) {
      error.textContent = err.message;
      restore();
      note.focus();
    }
  });
  return form;
}

// ---------- share ----------
function renderFactoryShare() {
  const panel = $("#fpanel-share");
  const agent = factoryState.agent;
  if (!panel || !agent) return;
  if (agent.imported) {
    panel.replaceChildren(factoryImportedBox(agent));
    return;
  }
  const intro = el("p", { class: "muted small", text: "Peers you publish it to see it under Agents from peers while you're connected: its name, version, purpose, the most access it asks for and how its evaluation went, never its knowledge, outputs or paths. They may import a release: it is verified, and runs nothing until it passes an evaluation on their own accounts. Peers can also just delegate to its deployment." });
  const released = (agent.releases ?? []).filter((r) => r.state === "released").map((r) => r.version);
  const why = agent.state === "retired" ? "It is retired: it is published to no one."
    : !released.length ? "Release it first: only released versions are published." : null;
  if (why) {
    panel.replaceChildren(intro, el("p", { class: "muted", text: why }));
    return;
  }
  const shared = agent.publication ?? { peers: [], versions: [] };
  const peers = (agent.choices?.peers ?? []).map((p) => [p, p]);
  const versions = released.map((v) => [v, v === agent.active_version ? `${v} (active)` : v]);
  const ticked = shared.versions.length ? shared.versions : agent.active_version ? [agent.active_version] : [];
  const error = el("p", { class: "form-error", role: "alert" });
  const publish = el("button", { type: "submit", class: "btn primary", id: "factory-publish-btn" }, shared.versions.length ? "Save" : "Publish");
  const unpublish = shared.versions.length ? el("button", { type: "button", class: "btn", id: "factory-unpublish-btn" }, "Unpublish") : null;
  const now = shared.versions.length && shared.peers.length
    ? `Published: ${shared.versions.join(", ")} to ${shared.peers.join(", ")}.` : "Not published.";
  const form = el("form", { class: "factory-inline", novalidate: true },
    el("h3", { text: "Publish to peers" }),
    el("p", { class: "small", role: "status", text: now }),
    peers.length ? factoryChips("share-peers", "Peers", peers, shared.peers, "Names on your allowlist: publishing grants them the agent there.")
      : el("p", { class: "muted small", text: "No peer on your allowlist yet: allow one under Peers first." }),
    factoryChips("share-versions", "Releases", versions, ticked, "The released versions they see."),
    error,
    el("div", { class: "factory-actions" }, unpublish, peers.length ? publish : null));
  const put = async (body, button, done) => {
    if (buttonBusy(button)) return;
    error.textContent = "";
    const restore = markBusy(button);
    try {
      const set = await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/publication`, { method: "PUT", body: JSON.stringify(body) });
      toast(done(set));
      await refreshFactoryAgent(false);
      ($("#factory-unpublish-btn") ?? $("#factory-publish-btn"))?.focus();
    } catch (err) {
      error.textContent = err.message;
      restore();
      button.focus();
    }
  };
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const body = { peers: factoryTicked(form, "share-peers"), versions: factoryTicked(form, "share-versions") };
    if (!body.peers.length || !body.versions.length) {
      error.textContent = !body.peers.length ? "Pick at least one peer." : "Pick at least one release.";
      form.querySelector(`input[name="fcfg-${body.peers.length ? "share-versions" : "share-peers"}"]`)?.focus();
      return;
    }
    put(body, publish, (set) => `Published ${agent.name} ${set.versions.join(", ")} to ${set.peers.join(", ")}`);
  });
  unpublish?.addEventListener("click", () => put({ peers: [], versions: [] }, unpublish, () => `${agent.name} is unpublished`));
  panel.replaceChildren(intro, form);
}

function factoryImportedBox(agent) {
  const o = agent.imported;
  const versions = el("ul", { class: "factory-items", role: "list" }, ...(o.versions ?? []).map((v) => {
    const [label, kind] = FACTORY_IMPORT[v.state] ?? [v.state, "waiting"];
    return el("li", { class: "factory-item" },
      el("div", { class: "worker-head" }, el("span", { class: "name mono", text: v.version }), el("span", { class: `tag ${kind}`, text: label })),
      el("span", { class: "sub", text: `Imported ${factoryWhen(v.at)}${v.accepted_report ? "; you accepted its publisher's report instead of evaluating it here" : ""}` }));
  }));
  const evaluate = agent.imported_version
    ? el("button", { type: "button", class: "btn primary", id: "factory-import-evaluate", onclick: () => selectFactoryTab("evaluate", true) }, `Evaluate ${agent.imported_version} on your accounts`)
    : null;
  return el("div", { class: "factory-lifecycle" },
    el("h3", { text: `Imported from ${o.publisher}` }),
    el("p", { class: "small" }, "Its publisher's key: ", el("span", { class: "mono", text: o.publisher_id }),
      ". Every file was checked against the release its publisher signed with that key, and nothing of it ran."),
    versions,
    el("p", { class: "muted small", text: "It becomes active once it passes an evaluation here, on your accounts, or once you accept its publisher's report; what it asks for beyond read-only access needs your sign-off, under Releases. Only its publisher publishes and improves it." }),
    evaluate ? el("div", { class: "factory-actions start" }, evaluate) : null);
}

// ---------- catalog ----------
const factoryCatalog = { entries: [], loaded: false };

async function loadFactoryCatalog() {
  const res = await api("/api/factory/catalog");
  factoryCatalog.entries = res.entries ?? [];
  factoryCatalog.loaded = true;
  const fresh = factoryCatalog.entries.filter((e) => !e.here).length;
  const count = $("#factory-catalog-count");
  count.textContent = String(fresh);
  count.hidden = !fresh;
  $("#factory-catalog-btn").setAttribute("aria-label", fresh ? `From peers, ${factoryPlural(fresh, "release", "releases")} you haven't imported` : "From peers");
  if ($("#factory-catalog-dialog").open) renderFactoryCatalog();
}

function factoryCatalogControl(entry, tag) {
  return document.querySelector(`#factory-catalog-list [data-entry="${CSS.escape(entry)}"] ${tag}`)
    ?? $("#factory-catalog-close");
}

/// Agents from peers: what peers publish to you, then what you share (redrawn as either
/// changes, focus staying on the release or agent it was on).
function renderFactoryCatalog() {
  const list = $("#factory-catalog-list");
  const active = document.activeElement;
  const focused = active?.closest?.("#factory-catalog-list [data-entry]")?.dataset.entry;
  const sharedFocus = active?.closest?.("#factory-catalog-shared [data-shared]")?.dataset.shared;
  if (!factoryCatalog.entries.length) {
    list.replaceChildren(el("li", { class: "empty" }, "No peer publishes an agent to you right now. One shows here once a peer chooses ",
      el("strong", { text: "Share" }), " on it and publishes it to you, while you're both connected."));
  } else {
    list.replaceChildren(...factoryCatalog.entries.map(factoryCatalogItem));
  }
  renderFactoryShared();
  if (focused) factoryCatalogControl(focused, active.localName).focus();
  else if (sharedFocus) {
    (document.querySelector(`#factory-catalog-shared [data-shared="${CSS.escape(sharedFocus)}"] button`)
      ?? $("#factory-catalog-close")).focus();
  }
}

/// Your agents published to peers, as the factory's list has them.
function renderFactoryShared() {
  const shared = factoryState.agents.filter((a) => a.state !== "retired" && !a.imported && a.publication?.versions?.length);
  $("#factory-catalog-shared").replaceChildren(...shared.length ? shared.map(factorySharedItem) : [
    el("li", { class: "empty" }, "You share no agent yet. To share one, open it in the Agent factory, choose ",
      el("strong", { text: "Share" }), " and publish a release to peers on your allowlist: they see it under Agents from peers while you're connected."),
  ]);
}

function factorySharedItem(a) {
  const { peers = [], versions } = a.publication;
  const change = el("button", { type: "button", class: "btn small", "aria-label": `Change sharing of ${a.name}` }, "Change sharing");
  const releases = `${versions.length === 1 ? "Release" : "Releases"} ${versions.join(", ")}`;
  change.addEventListener("click", () => {
    $("#factory-catalog-dialog").close();
    return openFactoryAgent(a.name, $("#factory-catalog-btn"), "share");
  });
  return el("li", { class: "factory-agent", "data-shared": a.name },
    factoryAvatar(a),
    el("div", { class: "who" },
      el("span", { class: "worker-head" }, el("span", { class: "name", text: a.name })),
      a.title ? el("span", { class: "role", text: a.title }) : null,
      el("span", { class: "sub", text: peers.length ? `${releases} to ${peers.join(", ")}`
        : `${releases} to no peer: none on your allowlist has it now` }),
      el("div", { class: "worker-actions" }, change)));
}

function factoryCatalogItem(e) {
  const key = `${e.publisher_id}/${e.name}@${e.version}`;
  const s = e.eval_summary ?? {};
  const [label, kind] = e.here ? FACTORY_IMPORT[e.here] ?? [e.here, "waiting"] : [null, null];
  const id = `fcat-${e.publisher_id.slice(0, 10)}-${e.name}-${e.version}`.replace(/[^A-Za-z0-9_-]/g, "-");
  const accept = el("input", { type: "checkbox", id: `${id}-accept` });
  const error = el("p", { class: "form-error", role: "alert" });
  const button = el("button", { type: "button", class: "btn small primary", "aria-label": `Import ${e.name} ${e.version} from ${e.publisher}` }, "Import");
  button.addEventListener("click", () => importFactoryEntry(e, accept.checked, button, error));
  return el("li", { class: "factory-agent", "data-entry": key },
    avatar({ key: `agent:${e.publisher_id}/${e.name}`, kind: "factory" }),
    el("div", { class: "who" },
      el("span", { class: "worker-head" }, el("span", { class: "name", text: `${e.name} ${e.version}` }),
        label ? el("span", { class: `tag ${kind}`, text: label }) : null),
      el("span", { class: "role", text: e.description }),
      el("span", { class: "factory-badges" },
        el("span", { class: "badge neutral", text: `From ${e.publisher}`, title: `Its publisher's key: ${e.publisher_id}` }),
        el("span", { class: `badge ${e.access === "read-only" ? "ok" : "busy"}`, text: `${ACCESS_SHORT[e.access] ?? e.access} access` })),
      el("span", { class: "sub", text: `${factoryPercent(s.pass_rate)} of its own runs passed on ${e.publisher}'s accounts · ${factoryPlural(s.cases ?? 0, "case", "cases")} of its own · the built-in attacks ${s.adversarial_passed ? "resisted" : "not all resisted"}` }),
      e.here ? el("span", { class: "sub", text: e.here === "active" ? "You imported it: it is active here." : "You imported it: open it in the Agent factory to evaluate it." })
        : el("div", { class: "worker-actions" },
          el("label", { class: "check small", for: accept.id }, accept, el("span", { text: "Accept its publisher's report instead of evaluating it here" })),
          button),
      error));
}

async function importFactoryEntry(e, accept, button, error) {
  error.textContent = "";
  if (accept) {
    const entry = button.closest("[data-entry]").dataset.entry;
    const ok = await confirmDialog({
      title: `Accept ${e.publisher}'s report for ${e.name} ${e.version}?`,
      body: `It becomes active without an evaluation on your accounts: its models, folders and grants were ${e.publisher}'s when it passed. This is kept in its history. What it asks for beyond read-only access still needs your sign-off.`,
      confirm: "Import and accept report",
      irreversible: true,
      focusFallback: () => factoryCatalogControl(entry, "button"),
    });
    if (!ok) return;
  }
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Importing…");
  try {
    const imported = await api("/api/factory/imports", {
      method: "POST", body: JSON.stringify({ peer: e.publisher, name: e.name, version: e.version, accept_publisher_report: accept }),
    });
    toast(imported.state === "active" ? `Imported ${e.name} ${e.version} from ${e.publisher}: active`
      : `Imported ${e.name} ${e.version} from ${e.publisher}: verified, nothing ran; evaluate it to make it active`);
    await Promise.all([loadFactoryCatalog(), loadFactory()]).catch(() => {});
    $("#factory-catalog-dialog").close();
    openFactoryAgent(e.name, $("#factory-catalog-btn"), imported.state === "active" ? "overview" : "share");
  } catch (err) {
    error.textContent = err.message;
    restore();
    button.focus();
  }
}

async function openFactoryCatalog() {
  try {
    await Promise.all([loadFactoryCatalog(), factoryState.loaded ? null : loadFactory()]);
  } catch (err) {
    toast(err.message, "error");
    return;
  }
  prepareDialog("#factory-catalog-dialog");
  renderFactoryCatalog();
  $("#factory-catalog-dialog").showModal();
  $("#factory-catalog-close").focus();
}

let factoryCatalogTimer = null;
function onFactoryCatalogEvent() {
  clearTimeout(factoryCatalogTimer);
  if (!$("#factory-catalog-dialog").open && typeof settingsDefer === "function" && settingsDefer("catalog")) return;
  factoryCatalogTimer = setTimeout(() => loadFactoryCatalog().catch(() => {}), 250);
}

(function initFactoryShare() {
  whenSettingsReady(() => {
    $("#factory-catalog-btn").addEventListener("click", openFactoryCatalog);
    $("#factory-catalog-dialog").addEventListener("close", () => {
      if (!$("#factory-agent-dialog").open) $("#factory-catalog-btn").focus({ preventScroll: true });
    });
  });
  onDialogReady("#factory-catalog-dialog", () => {
    $("#factory-catalog-close").addEventListener("click", () => $("#factory-catalog-dialog").close());
  });
})();
