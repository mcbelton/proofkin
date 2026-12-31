// Proofkin web UI: the agent factory. Agents you design as blueprints, check, and prove
// with evaluations before they work: a draft from a template or your words, configured
// with a form (or as JSON), its problems with their fixes, an estimate before anything
// runs, live progress, and the report (the release gate, each model's results and the
// failing runs). Then they run: signed releases and their sign-offs, deployments as
// digital workers with a canary, rollback, budgets, metrics by release, deprecation and
// retirement; drift watches, improvements and sharing with peers are in factory-share.js,
// and the work a release did, with its time-saved baselines, in factory-work.js.
// Uses app.js helpers: $, el, api, toast, confirmDialog, stamp, providerLabel and
// ACCESS_SHORT.
"use strict";

const factoryState = {
  loaded: false,
  agents: [],
  templates: null,
  open: null, // the agent shown in the dialog: its name
  agent: null, // GET /api/factory/agents/{name}
  draft: null, // GET /api/factory/drafts/{name}
  tab: "overview",
  editMode: "form", // Configure: "form" or "json"
  formEdited: false,
  jsonEdited: false,
  estimate: null,
  report: null, // the evaluation shown under Evaluations
  reportPicked: false, // the owner picked it (else the newest is shown)
  opener: null,
  releaseOpen: new Set(), // releases whose details are open
  retiredOpen: false, // the list's Retired group is open
  metricsSince: "7d",
  work: null, // Releases' Work it did (factory-work.js): its choices, kept for the agent shown
  rows: 0, // ids for the form's rows
  monitorEstimate: null, // { agent, estimate }: failure monitoring's budget impact, shown before it turns on
  observationsPicked: new Set(), // observations ticked under Improve, kept while they redraw
  declining: null, // { id, note }: the proposal whose Decline form is open
  releaseFrom: null, // the evaluation Releases offers first: a proposal's, sent on from Improve
  offered: null, // the goal ([template, description]) whose matching agents New agent shows: creating it again makes a variant
  removed: new Map(), // agents deleted here whose Undo still lasts: name → { at: its place in the list, offer }
};
// How long the server keeps a deleted agent to restore, when its answer doesn't say (#3357).
const FACTORY_UNDO_MS = 10 * 60_000;
const FACTORY_NAME = /^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/;
const FACTORY_STATES = { running: ["Running", "running"], evaluating: ["Evaluating", "running"], passed: ["Passed", "done"], failed: ["Failed", "failed"], cancelled: ["Cancelled", "cancelled"] };

function factoryPlural(n, one, many) {
  return `${n} ${n === 1 ? one : many}`;
}

function factoryRoute(r) {
  if (!r) return "";
  const model = r.model ? ` ${r.model}` : " (its default model)";
  return `${providerLabel(r.provider)}${model}${r.effort ? `, ${r.effort} reasoning` : ""}`;
}

/// A model in the factory's own words, as Activity says it (src/factory/routing.rs): e.g.
/// "copilot claude-opus-5.5 (max reasoning)".
function factoryRouteWords(r) {
  if (!r.model) return `${r.provider} (its default model${r.effort ? `, ${r.effort} reasoning` : ""})`;
  return `${r.provider} ${r.model}${r.effort ? ` (${r.effort} reasoning)` : ""}`;
}

function factoryPercent(x) {
  return `${Math.round((x ?? 0) * 100)}%`;
}

function factoryRunsPerCase(e) {
  if (e.repetitions == null) return "Runs per case unknown";
  return `${factoryPlural(e.repetitions, "run", "runs")} per case`;
}

function factorySmokeReason(e) {
  const why = e?.gate?.reasons?.[0] ?? e?.reason;
  return !e?.canary && why?.startsWith("smoke check:") ? why : null;
}

function factoryEvaluationStatus(e) {
  if (e.state === "running" && !e.running) return ["Stopped", "waiting"];
  return FACTORY_STATES[e.state] ?? [e.state, "waiting"];
}

// A read started before a completion event must not put the agent back to work.
let factoryListRead = 0;
// A catch-up asked for by a read that a newer one overtook is still owed: the read whose list
// is shown does it.
let factoryCatchUp = false;
async function loadFactory(catchUp = true) {
  const read = ++factoryListRead;
  factoryCatchUp ||= catchUp;
  const res = await api("/api/factory/agents");
  if (read !== factoryListRead) return false;
  const behind = factoryCatchUp;
  factoryCatchUp = false;
  factoryState.agents = res.agents;
  factoryState.loaded = true;
  // One deleted here that is back (restored, or made again) has nothing left to undo.
  for (const [name, removed] of factoryState.removed) {
    if (!res.agents.some((a) => a.name === name)) continue;
    factoryState.removed.delete(name);
    removed.offer?.end();
  }
  renderFactory();
  // Shared by you, in Agents from peers, follows the list.
  if ($("#factory-catalog-dialog").open) renderFactoryCatalog();
  // A hidden tab misses events. A fresh list on reconnect must also release the
  // open dialog's controls if the job finished while the stream was closed.
  if (behind && $("#factory-agent-dialog").open) {
    const row = res.agents.find((a) => a.name === factoryState.open);
    const current = factoryState.agent;
    if (row && (row.activity !== current?.activity
        || JSON.stringify(row.improvement) !== JSON.stringify(current?.improvement)
        || JSON.stringify(row.evaluations?.[0]) !== JSON.stringify(current?.evaluations?.find((e) => !e.canary)))) {
      await refreshOpenFactoryAgent();
    }
  }
  return true;
}

function renderFactory() {
  if (!factoryState.loaded || deferUntilSettings(renderFactory)) return;
  const list = $("#factory-list");
  // An agent deleted here keeps its place, with its Undo, while that lasts.
  const removed = [...factoryState.removed].filter(([name]) => !factoryState.agents.some((a) => a.name === name))
    .sort((a, b) => a[1].at - b[1].at);
  if (!factoryState.agents.length && !removed.length) {
    list.replaceChildren(el("li", { class: "empty" }, "Agents you design, prove with evaluations and then run. ",
      el("strong", { text: "New agent" }), " starts one from a template or your words."));
    return;
  }
  // Redrawn as evaluations move on: focus stays on the agent (or Retired, or an Undo) it was on.
  const active = document.activeElement;
  const focused = active?.closest?.("#factory-list [data-agent]")?.dataset.agent;
  const onRetired = Boolean(active?.closest?.("#factory-list .factory-retired summary"));
  const onUndo = active?.closest?.("#factory-list [data-agent-removed]")?.dataset.agentRemoved;
  let n = 0;
  const node = (a) => factoryNode(a, `fagent-${n++}`);
  const retired = factoryState.agents.filter((a) => a.state === "retired");
  const rows = factoryState.agents.filter((a) => a.state !== "retired").map(node);
  for (const [name, r] of removed) rows.splice(Math.min(r.at, rows.length), 0, factoryRemovedItem(name));
  if (retired.length) {
    rows.push(el("li", { class: "factory-retired" },
      el("details", { open: factoryState.retiredOpen, ontoggle: (e) => { factoryState.retiredOpen = e.currentTarget.open; } },
        el("summary", { text: `Retired (${retired.length})` }),
        el("ul", { class: "list", role: "list" }, ...retired.map(node)))));
  }
  list.replaceChildren(...rows);
  if (focused) factoryAgentButton(focused)?.focus();
  else if (onRetired) list.querySelector(".factory-retired summary")?.focus();
  else if (onUndo) list.querySelector(`[data-agent-removed="${CSS.escape(onUndo)}"] [data-undo]`)?.focus();
}

/** Where agent `name`, just deleted here, was in the list: its Undo shows there while it lasts
 * (see deleteFactoryAgent). */
function factoryRemovedItem(name) {
  const host = el("li", { class: "factory-removed", "data-agent-removed": name });
  const offered = undoOffered(`factory:${name}`);
  if (offered) host.append(offered);
  return host;
}

/// The button that opens the agent in the list; under a collapsed Retired, it opens that.
function factoryAgentButton(name) {
  const button = document.querySelector(`#factory-list [data-agent="${CSS.escape(name)}"] button`);
  const group = button?.closest(".factory-retired details");
  if (group && !group.open) {
    group.open = true;
    factoryState.retiredOpen = true;
  }
  return button;
}

const FACTORY_WORK_NOTE = "Your model is still working. You can close this page.";
function factoryWorking(activity) {
  const label = { drafting: "Drafting", evaluating: "Evaluating", improving: "Improving" }[activity];
  return `${label} · ${FACTORY_WORK_NOTE}`;
}

function factoryImprovementResult(improvement) {
  if (improvement?.state === "failed") return `Improvement failed: ${improvement.reason}`;
  if (improvement?.state !== "ready") return "";
  return improvement.evaluation_error ? `Improvement ${improvement.proposal_id} couldn't be evaluated: ${improvement.evaluation_error}`
    : `Last proposal: ${improvement.proposal_id} (see Improve)`;
}

/// The agent's line in the list: what needs its owner's attention or, when all is well, its
/// release and the model its evaluations recommend.
function factoryStatus(a) {
  const v = a.active_version;
  if (a.state === "retired") return { text: v ? `Last release ${v}` : "Never released" };
  if (a.state === "drafting") return { text: FACTORY_WORK_NOTE };
  if (a.state === "failed") return { text: `${a.reason} · Try again with New agent`, attention: true };
  const e = a.evaluations?.[0];
  const notes = [];
  if (a.activity) {
    notes.push(factoryWorking(a.activity));
    if (a.activity === "evaluating" && e?.running) notes.push(`${e.done} of ${factoryPlural(e.total, "run", "runs")} done`);
    return { text: notes.join(" · "), attention: true };
  }
  if (a.improvement?.state === "failed" || a.improvement?.evaluation_error) notes.push(factoryImprovementResult(a.improvement));
  if (a.errors) notes.push(factoryPlural(a.errors, "blueprint error", "blueprint errors"));
  if (e?.state === "running") {
    notes.push(e.running ? `Evaluating · ${e.done} of ${factoryPlural(e.total, "run", "runs")} done`
      : `Evaluation stopped at ${e.done} of ${e.total} runs: open it to start another`);
  } else if (e?.state === "failed") {
    const reason = e.error || e.gate?.reasons?.[0];
    notes.push(`Evaluation failed: ${reason || "open it to see why"}`);
  } else if (!v && e?.state === "cancelled") {
    notes.push("Evaluation cancelled: open it to start another");
  } else if (!v && e?.state === "passed" && !a.waiting) {
    notes.push("Evaluation passed: open it to release it");
  } else if (!v && !e) {
    notes.push(a.state === "imported" ? "Not evaluated here yet: open it to evaluate it" : "Not evaluated yet: open it to evaluate it");
  }
  if (notes.length) return { text: notes.join(" · "), attention: true };
  if (!v) return { text: "Not released yet", attention: true };
  const model = a.evaluations?.find((x) => x.recommended)?.recommended;
  return { text: `Release ${v}${model ? ` · recommended model: ${factoryRoute(model)}` : ""}` };
}

/// Keyed by its publisher (this agent, unless it was imported) and name: the same agent
/// looks the same in its publisher's list, the catalog, its dialog and where it was imported.
function factoryAvatar(a) {
  return avatar({ key: `agent:${a.imported?.publisher_id ?? state.me?.id}/${a.name}`, kind: "factory" });
}

function factoryNode(a, id) {
  const stateLabel = { drafting: "Drafting", failed: "Draft failed", draft: "Draft", active: "Active", deprecated: "Deprecated", retired: "Retired", imported: "Imported" }[a.state] ?? a.state;
  const pending = a.state === "drafting" || a.state === "failed";
  const kind = { active: "done", drafting: "running", failed: "failed" }[a.state] ?? "waiting";
  const status = factoryStatus(a);
  const deployed = a.deployments ?? [];
  const running = deployed.filter((d) => d.running).length;
  const badges = [
    // When all is well its line names the release; when not, the release shows here.
    a.active_version && status.attention ? el("span", {
      class: "badge ok", title: `The release plans use as agent=${a.name}`, text: `Release ${a.active_version}`,
    }) : null,
    a.active_version && a.state !== "retired" && !a.activity && a.evaluations?.[0]?.state === "passed"
      ? el("span", { class: "badge ok", text: "Evaluation passed" }) : null,
    a.improvement?.state === "ready" && !a.improvement.evaluation_error
      ? el("span", { class: "badge neutral", text: `Last proposal: ${a.improvement.proposal_id}` }) : null,
    a.waiting ? el("span", { class: "badge busy", text: `${factoryPlural(a.waiting, "release waits", "releases wait")} for sign-off` }) : null,
    deployed.length ? el("span", { class: "badge neutral", title: deployed.map((d) => `${d.worker}: ${d.version}, ${d.state}`).join("; "),
      text: `${factoryPlural(deployed.length, "deployment", "deployments")}${running ? `, ${running} running here` : ""}` }) : null,
    a.imported ? el("span", { class: "badge neutral", title: `Imported: its publisher's key is ${a.imported.publisher_id}`, text: `From ${a.imported.publisher}` }) : null,
    a.watch?.incident_open ? el("span", { class: "badge danger", text: "Drift incident open" }) : null,
    factoryWatchBadge(a),
    a.publication?.versions?.length && a.publication?.peers?.length
      ? el("span", { class: "badge neutral", title: `Published ${a.publication.versions.join(", ")} to ${a.publication.peers.join(", ")}`, text: `Published to ${factoryPlural(a.publication.peers.length, "peer", "peers")}` }) : null,
  ].filter(Boolean);
  // A reservation has no blueprint to open yet; a failed one can only be dismissed.
  const dismiss = a.state === "failed" ? el("button", {
    type: "button", class: "btn small factory-dismiss", "aria-label": `Dismiss the failed draft ${a.name}`,
    onclick: (e) => dismissFactoryDraft(a.name, e.currentTarget),
  }, "Dismiss") : null;
  return el("li", { class: "factory-agent", "data-agent": a.name },
    el(pending ? "div" : "button", pending ? { class: "factory-open", role: "status" } : {
      type: "button", class: "factory-open", "aria-labelledby": `${id}-name ${id}-state`, "aria-describedby": `${id}-about`,
      onclick: (e) => openFactoryAgent(a.name, e.currentTarget),
    },
      factoryAvatar(a),
      el("span", { class: "who" },
        el("span", { class: "worker-head" }, el("span", { class: "name", id: `${id}-name`, text: a.name }),
          el("span", { class: `tag ${kind}`, id: `${id}-state`, text: stateLabel })),
        el("span", { class: "factory-about", id: `${id}-about` },
          a.title ? el("span", { class: "role", text: a.title }) : null,
          badges.length ? el("span", { class: "factory-badges" }, ...badges) : null,
          el("span", { class: status.attention ? "sub attention" : "sub", text: status.text })))), dismiss);
}

/// Whether its real failures are watched (failure monitoring, its drift watch), and how many
/// observed failures have no proposal yet. A retired agent isn't watched, and an agent never
/// released has nothing running to watch unless its owner turned something on.
function factoryWatchBadge(a) {
  const w = a.watch_status;
  if (!w || a.state === "retired") return null;
  if (w.open) return el("span", { class: "badge danger", title: w.text, text: `${factoryPlural(w.open, "failure", "failures")} to review` });
  if (w.state !== "unwatched") return el("span", { class: "badge neutral", title: w.text, text: "Watched" });
  return a.active_version ? el("span", { class: "badge neutral", title: w.text, text: "Not watched" }) : null;
}

// ---------- new agent ----------
async function openFactoryNew(prefill) {
  try {
    if (!factoryState.templates) factoryState.templates = (await api("/api/factory/templates")).templates;
  } catch (err) {
    toast(err.message, "error");
    return;
  }
  prepareDialog("#factory-new-dialog");
  if (prefill) {
    $("#factory-description").value = prefill.goal;
    $("#factory-new-needs").value = prefill.needs.join(", ");
  }
  $("#factory-new-error").textContent = "";
  factoryNewOffer(null);
  const picked = document.querySelector("#factory-templates input:checked")?.value ?? "";
  const option = (value, title, about) => el("label", { class: "factory-template" },
    el("input", { type: "radio", name: "factory-template", value, checked: value === picked || undefined }),
    el("span", {}, el("span", { class: "t-title", text: title }), el("span", { class: "t-purpose", text: about })));
  $("#factory-templates").replaceChildren(
    option("", "No template", "Your model writes the draft from your words alone."),
    ...factoryState.templates.map((t) => option(t.name, t.title,
      `${t.purpose} · ${(ACCESS_SHORT[t.access] ?? t.access).toLowerCase()} · ${factoryPlural(t.eval_cases, "case", "cases")}${t.needs ? ` · ${t.needs}` : ""}`)));
  $("#factory-new-dialog").showModal();
  $("#factory-name").focus();
}

async function submitFactoryNew(e) {
  e.preventDefault();
  const error = $("#factory-new-error");
  error.textContent = "";
  const nameInput = $("#factory-name");
  const name = nameInput.value.trim();
  const template = document.querySelector("#factory-templates input:checked")?.value ?? "";
  const description = $("#factory-description").value.trim();
  const needsInput = $("#factory-new-needs");
  const needs = needsInput.value.split(/[,\n]/).map((n) => n.trim()).filter(Boolean);
  nameInput.removeAttribute("aria-invalid");
  needsInput.removeAttribute("aria-invalid");
  if (!FACTORY_NAME.test(name)) {
    error.textContent = name ? "A name may only use letters, digits, '-', '_' and '.' (not first)." : "Enter a name.";
    nameInput.setAttribute("aria-invalid", "true");
    nameInput.focus();
    return;
  }
  if (!template && !description) {
    error.textContent = "Say what the agent should do, or pick a template.";
    $("#factory-description").focus();
    return;
  }
  if (needs.length && !description) {
    error.textContent = "Say what the agent should do: your model's draft asks for what it must have.";
    $("#factory-description").focus();
    return;
  }
  const button = $("#factory-new-submit");
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Starting…");
  try {
    const body = { name };
    if (template) body.template = template;
    if (description) body.description = description;
    if (needs.length) body.needs = needs;
    // The offer stands for this goal: drafting it again as it is makes a variant on purpose.
    const goal = JSON.stringify([template, description, needs]);
    if (factoryState.offered === goal) body.variant = true;
    const draft = await api("/api/factory/drafts", { method: "POST", body: JSON.stringify(body) });
    if (draft.outcome) {
      // Agents here already fit it: nothing was drafted.
      factoryNewOffer(draft);
      factoryState.offered = goal;
      button.focus();
      return;
    }
    factoryNewOffer(null);
    $("#factory-new-form").reset();
    $("#factory-new-dialog").close();
    factoryStarted(draft);
  } catch (err) {
    error.textContent = err.message;
    const field = /name|taken|already/.test(err.message) ? nameInput
      : needs.some((n) => err.message.includes(n)) ? needsInput
        : /description/.test(err.message) ? $("#factory-description") : null;
    if (field === needsInput) needsInput.setAttribute("aria-invalid", "true");
    (field ?? button).focus();
  } finally {
    restore();
    $("#factory-new-progress").textContent = "";
  }
}

// ---------- the agents that already fit a goal (#3046) ----------
/// How a match stands here, as a badge: usable releases apart from imports that still need
/// the owner's sign-off or an evaluation here; and where its agent shows what to do next.
const FACTORY_STANDING = {
  usable: { label: "Usable here", kind: "ok", tab: "overview", open: (a) => `Open ${a}` },
  "needs-approval": { label: "Needs your sign-off", kind: "busy", tab: "releases", open: (a) => `Open ${a} to sign it off` },
  "needs-evaluation": { label: "Needs an evaluation here", kind: "busy", tab: "evaluate", open: (a) => `Open ${a} to evaluate it` },
};

/// Match `m` can be used as it is: usable here, covering every need, nothing before its use.
function factoryMatchReady(m) {
  return m.standing === "usable" && !m.gaps.length && !m.notes?.length;
}

/// What a search for agents found, in a line: the one to reuse, the candidates to choose
/// from, or that none fits. With `variant`, the owner was about to create a draft, which
/// stays possible as a variant made on purpose.
function factoryOfferText(found, variant) {
  const instead = variant ? "create your draft anyway, as a variant on purpose" : "make a new agent";
  const p = found.picked;
  if (p) {
    return `${p.agent} ${p.version} already does this: it is evaluated and authorized here, and plans use it as agent=${p.agent}@${p.version}. Reuse it, or ${instead}.`;
  }
  const n = found.matches.length;
  const over = found.passed_over?.length ?? 0;
  const passed = over ? ` ${factoryPlural(over, "agent that would fit isn't", "agents that would fit aren't")} offered: see why below.` : "";
  if (found.outcome === "missing" || !n) return `No agent here fits this goal: make a new agent for it.${passed}`;
  const ready = found.matches.filter(factoryMatchReady).length;
  const choice = n === 1 ? "1 agent may fit, but it lacks a need or isn't ready to use here"
    : ready > 1 ? `${ready} agents cover every need and are ready to use`
      : `${n} agents may fit, but none both covers every need and is ready to use here`;
  return `${choice}: choose one to reuse, or ${instead}.${passed}`;
}

/// A match: its release and how it stands here, how much of the goal it covers and by what,
/// why it falls short, the evaluation behind it, and a button that opens it where its next
/// step is. `leave` closes the dialog it is in first; the agent's dialog goes back to `opener`.
function factoryMatchItem(m, needs, leave, opener) {
  const standing = FACTORY_STANDING[m.standing] ?? { label: m.standing, kind: "neutral", tab: "overview", open: (a) => `Open ${a}` };
  // The ranking score also credits wording in the purpose, not just covered needs.
  const coverage = needs ? m.covered.length / needs : 0;
  const ev = m.evidence ?? {};
  const attacks = ev.adversarial ?? { passed: 0, total: 0 };
  const evidence = [
    `Evaluation ${ev.evaluation}`,
    ev.finished ? stamp(Date.parse(ev.finished)) : null,
    ev.here ? "run by your agent" : `signed by ${ev.signer}, not run here`,
    `${factoryPercent(ev.pass_rate)} of its runs passed on ${factoryPlural(ev.cases ?? 0, "case", "cases")}`,
    attacks.total ? `${attacks.passed} of ${attacks.total} built-in attacks resisted` : "no built-in attacks run",
    ev.model ? `on ${ev.model}` : null,
  ].filter(Boolean).join(" · ");
  const open = el("button", { type: "button", class: "btn small" }, standing.open(m.agent));
  open.addEventListener("click", () => {
    leave();
    return openFactoryAgent(m.agent, opener, standing.tab);
  });
  return el("li", { class: "factory-item factory-match", "data-match": `${m.agent}@${m.version}` },
    el("span", { class: "worker-head" },
      el("strong", { text: `${m.agent} ${m.version}` }),
      el("span", { class: `badge ${standing.kind}`, text: standing.label }),
      m.publisher ? el("span", { class: "badge neutral", text: `From ${m.publisher}` }) : null),
    m.title ? el("span", { class: "muted", text: m.title }) : null,
    el("span", { text: `Fits ${factoryPercent(coverage)} of the goal: it covers ${m.covered.length} of ${factoryPlural(needs, "need", "needs")}.` }),
    m.covered.length || m.gaps.length ? el("ul", {},
      ...m.covered.map((c) => el("li", { text: `Covers: ${c.need} — ${c.by}${c.pass_rate == null ? "" : `, ${factoryPercent(c.pass_rate)} of their runs passed`}` })),
      ...m.gaps.map((g) => el("li", { text: `Lacks: ${g.need} — ${g.why}` }))) : null,
    el("span", { class: "muted small", text: evidence }),
    ...(m.notes ?? []).map((n) => el("span", { text: `Before it is used: ${n}.` })),
    el("div", { class: "worker-actions" }, open));
}

/// The releases that would have fit but are never offered (retired, not verified or not
/// authorized here), each with why.
function factoryPassedOver(passed) {
  if (!passed?.length) return null;
  return el("details", { class: "factory-passed" },
    el("summary", { text: `Not offered (${passed.length}): retired, not verified or not authorized here` }),
    el("ul", {}, ...passed.map((p) => el("li", { text: `${p.agent}${p.version ? ` ${p.version}` : ""}: ${p.why}` }))));
}

/// Shows what a search for agents found: its line in `offer`, then in `box` the matches (best
/// first), those passed over and `extra`. `variant`, `leave` and `opener` as
/// factoryOfferText and factoryMatchItem take them.
function renderFactoryMatches(found, { offer, box, variant = false, leave, opener, extra = [] }) {
  offer.textContent = factoryOfferText(found, variant);
  const items = found.matches.map((m) => factoryMatchItem(m, found.needs.length, leave, opener));
  const parts = [
    items.length ? el("ul", { class: "factory-items", role: "list", "aria-label": "Agents that fit" }, ...items) : null,
    factoryPassedOver(found.passed_over),
    ...extra,
  ].filter(Boolean);
  box.replaceChildren(...parts);
  box.hidden = !parts.length;
}

/// New agent offers the agents that already fit its goal (`found`, nothing drafted), its
/// Create draft becoming Create as a variant; with no `found` it offers none and drafts.
function factoryNewOffer(found) {
  const box = $("#factory-new-matches");
  if (!found) {
    factoryState.offered = null;
    $("#factory-new-offer").textContent = "";
    box.replaceChildren();
    box.hidden = true;
    $("#factory-new-submit").textContent = "Create draft";
    return;
  }
  renderFactoryMatches(found, { offer: $("#factory-new-offer"), box, variant: true,
    leave: () => $("#factory-new-dialog").close(), opener: $("#factory-new-btn") });
  $("#factory-new-submit").textContent = "Create as a variant";
}

function openFactoryFind() {
  prepareDialog("#factory-find-dialog");
  $("#factory-find-error").textContent = "";
  $("#factory-find-offer").textContent = "";
  $("#factory-find-matches").replaceChildren();
  $("#factory-find-matches").hidden = true;
  $("#factory-find-goal").removeAttribute("aria-invalid");
  $("#factory-find-needs").removeAttribute("aria-invalid");
  $("#factory-find-dialog").showModal();
  $("#factory-find-goal").focus();
}

async function submitFactoryFind(e) {
  e.preventDefault();
  const error = $("#factory-find-error");
  error.textContent = "";
  const goalInput = $("#factory-find-goal");
  const needsInput = $("#factory-find-needs");
  const goal = goalInput.value.trim();
  const needs = needsInput.value.split(/[,\n]/).map((n) => n.trim()).filter(Boolean);
  goalInput.removeAttribute("aria-invalid");
  needsInput.removeAttribute("aria-invalid");
  if (!goal && !needs.length) {
    error.textContent = "Say what the agent should do, or what it must have.";
    goalInput.setAttribute("aria-invalid", "true");
    goalInput.focus();
    return;
  }
  const button = $("#factory-find-submit");
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Finding…");
  const offer = $("#factory-find-offer");
  const box = $("#factory-find-matches");
  try {
    const found = await api("/api/factory/matches", { method: "POST", body: JSON.stringify({ goal, needs }) });
    // A goal in words can start a new agent; needs alone say too little to draft from.
    const create = goal ? el("div", { class: "worker-actions" }, el("button", {
      type: "button", class: "btn small", id: "factory-find-new",
      onclick: async () => {
        $("#factory-find-dialog").close();
        await openFactoryNew({ goal, needs });
      },
    }, "New agent from this goal")) : null;
    renderFactoryMatches(found, { offer, box, leave: () => $("#factory-find-dialog").close(),
      opener: $("#factory-find-btn"), extra: [create] });
  } catch (err) {
    offer.textContent = "";
    box.replaceChildren();
    box.hidden = true;
    error.textContent = err.message;
    // The server names a need it can't read as typed: that field, else the goal's.
    const field = needs.some((n) => err.message.includes(n)) ? needsInput : goalInput;
    field.setAttribute("aria-invalid", "true");
    field.focus();
  } finally {
    restore();
  }
}

// ---------- the agent ----------
async function openFactoryAgent(name, opener, tab = "overview") {
  factoryState.open = name;
  factoryState.opener = opener ?? null;
  factoryState.estimate = null;
  factoryState.report = null;
  factoryState.reportPicked = false;
  factoryState.releaseOpen = new Set();
  factoryState.work = null;
  factoryState.monitorEstimate = null;
  factoryState.observationsPicked = new Set();
  factoryState.declining = null;
  factoryState.releaseFrom = null;
  factoryNotice("");
  try {
    if (!await refreshFactoryAgent()) return;
  } catch (err) {
    // One deleted meanwhile says so in the card (factoryAgentDeleted).
    if (!err.gone) toast(err.message, "error");
    return;
  }
  selectFactoryTab(tab);
  $("#factory-agent-dialog").showModal();
  $(`#ftab-${tab}`).focus();
}

/// What, of the agent, its releases, deployments and lifecycle panels show.
function factoryLife(agent) {
  return JSON.stringify([agent?.state, agent?.active_version, agent?.replacement, agent?.purge_after,
    agent?.releases, agent?.deployments, agent?.history]);
}

/// The last evaluation Evaluate shows: a deployment's canary isn't one of the owner's.
function factoryLastEvaluation(agent) {
  return (agent?.evaluations ?? []).find((e) => !e.canary) ?? null;
}

/// What, of the agent, its Drift, Improve and Share panels show (but its proposals).
function factoryScale(agent) {
  return JSON.stringify([agent?.state, agent?.active_version, agent?.watch, agent?.publication, agent?.imported,
    agent?.imported_version, (agent?.releases ?? []).map((r) => [r.version, r.state]), agent?.choices?.peers]);
}

let factoryAgentRead = 0;
async function refreshFactoryAgent(force = true) {
  const read = ++factoryAgentRead;
  const name = factoryState.open;
  const enc = encodeURIComponent(name);
  const before = {
    draft: JSON.stringify(factoryState.draft),
    evaluations: JSON.stringify(factoryState.agent?.evaluations ?? []),
    last: JSON.stringify(factoryLastEvaluation(factoryState.agent)),
    running: factoryRunning()?.id ?? null,
    activity: factoryState.agent?.activity,
    improvement: JSON.stringify(factoryState.agent?.improvement),
    proposal: factoryState.agent?.improvement?.proposal_id,
    life: factoryLife(factoryState.agent),
    scale: factoryScale(factoryState.agent),
    proposals: JSON.stringify(factoryState.agent?.proposals ?? []),
    watching: factoryWatching(factoryState.agent),
  };
  // Only a draft there is is fetched (an import never has one): the first time, as the list says.
  const known = factoryState.agent?.name === name ? factoryState.agent : factoryState.agents?.find((a) => a.name === name);
  const skip = known?.has_draft === false;
  const [agent, fetched] = await Promise.all([
    api(`/api/factory/agents/${enc}`).catch((err) => {
      // Gone: deleted on another page or by proofkin factory delete (#3357).
      if (err?.status === 404 && factoryState.open === name && read === factoryAgentRead) {
        err.gone = true;
        factoryAgentDeleted(name);
      }
      throw err;
    }),
    skip ? null : api(`/api/factory/drafts/${enc}`).catch(() => null),
  ]);
  const draft = skip && agent.has_draft ? await api(`/api/factory/drafts/${enc}`).catch(() => null) : fetched;
  if (factoryState.open !== name || read !== factoryAgentRead) return false;
  prepareDialog("#factory-agent-dialog");
  factoryState.agent = agent;
  factoryState.draft = draft;
  $("#factory-agent-h").replaceChildren(factoryAvatar(agent), agent.title ? `${agent.name} · ${agent.title}` : agent.name);
  // Only what changed is drawn again: what the owner typed, picked or was shown stays.
  const draftChanged = force || JSON.stringify(draft) !== before.draft;
  const running = factoryRunning();
  const runningChanged = force || agent.activity !== before.activity || (running?.id ?? null) !== before.running;
  const evaluationsChanged = force || JSON.stringify(agent.evaluations) !== before.evaluations;
  const lifeChanged = force || factoryLife(agent) !== before.life;
  const proposed = agent.improvement?.proposal_id && agent.improvement.proposal_id !== before.proposal;
  if (proposed) factoryState.observationsPicked.clear();
  const lastChanged = JSON.stringify(factoryLastEvaluation(agent)) !== before.last;
  if (draftChanged || lifeChanged) renderFactoryOverview();
  else if (lastChanged) showFactoryOverviewEvaluation();
  if (draftChanged) {
    if (force || !factoryState.jsonEdited) renderFactoryBlueprint();
    if (force || !factoryState.formEdited) renderFactoryConfigure();
  }
  if (runningChanged || ((draftChanged || lastChanged) && !running)) renderFactoryEvaluate();
  else if (running) updateFactoryProgress(running);
  if (lifeChanged || evaluationsChanged) {
    renderFactoryReleases();
    renderFactoryDeployments();
  }
  if (factoryState.tab === "metrics" && (force || lifeChanged)) loadFactoryMetrics();
  // Their forms are drawn again only when what they show changed: what the owner typed stays.
  if (force || factoryScale(agent) !== before.scale) {
    renderFactoryDrift();
    renderFactoryImprove();
    renderFactoryShare();
  } else {
    if (proposed) renderFactoryImprove();
    else {
      if (runningChanged || JSON.stringify(agent.improvement) !== before.improvement) renderFactoryImproveStatus();
      if (JSON.stringify(agent.proposals ?? []) !== before.proposals) renderFactoryProposals();
    }
    if (factoryWatching(agent) !== before.watching) renderFactoryWatching();
  }
  if (evaluationsChanged) await renderFactoryReports();
  return factoryState.open === name && read === factoryAgentRead;
}

/// What, of the agent, its failure monitoring and observed failures show.
function factoryWatching(agent) {
  return JSON.stringify([agent?.watch_status, agent?.monitoring]);
}

function selectFactoryTab(name, focus = false) {
  const entering = factoryState.tab !== name;
  factoryState.tab = name;
  for (const tab of document.querySelectorAll("#factory-agent-dialog [role=tab]")) {
    const on = tab.dataset.tab === name;
    tab.setAttribute("aria-selected", String(on));
    tab.tabIndex = on ? 0 : -1;
    $(`#${tab.getAttribute("aria-controls")}`).hidden = !on;
    if (on && focus) tab.focus();
  }
  if (name === "metrics") return loadFactoryMetrics();
  // Coming back to Releases shows its work as it is now; drawing it again doesn't ask again.
  if (name === "releases") return loadFactoryWork(entering);
}

function factoryProblems(problems) {
  if (!problems.length) return el("p", { class: "muted small", text: "No problems: it can be built and evaluated." });
  return el("ul", { class: "factory-problems", role: "list" }, ...problems.map((p) => el("li", { class: p.error ? "error" : "warning" },
    el("span", { class: `tag ${p.error ? "failed" : "cancelled"}`, text: p.error ? "Error" : "Warning" }),
    el("span", { class: "p-text" },
      el("span", { text: p.message }),
      p.path ? el("span", { class: "mono muted small", text: ` ${p.path}` }) : null,
      p.fix ? el("span", { class: "p-fix small" }, "Fix: ", el("span", { class: "mono", text: p.fix })) : null))));
}

function showFactoryOverviewEvaluation() {
  const fact = $("#factory-overview-evaluation");
  if (!fact) return;
  const e = factoryLastEvaluation(factoryState.agent);
  if (!e) {
    fact.textContent = "Not evaluated yet";
    return;
  }
  const status = factorySmokeReason(e) ? "Smoke check, can't be released" : factoryEvaluationStatus(e)[0];
  // The draft's cases may have changed since this build was evaluated.
  const report = factoryState.report;
  if (report?.id === e.id && report.cases?.length && e.repetitions != null) {
    const own = report.cases.filter((c) => c.requirement != null).length;
    fact.textContent = `${status} · ${factoryPlural(own, "case", "cases")}, ${factoryPlural(e.repetitions, "run", "runs")} each, and the built-in attacks`;
  } else {
    fact.textContent = `${status} · ${factoryRunsPerCase(e)}`;
  }
}

function renderFactoryOverview() {
  const panel = $("#fpanel-overview");
  const draft = factoryState.draft;
  const agent = factoryState.agent;
  // An import has no draft: its blueprint is its bundle's (or, once active, its release's).
  const bp = draft?.blueprint ?? agent?.blueprint;
  if (!bp) {
    panel.replaceChildren(el("p", { class: "muted", text: "This agent has no draft here." }), factoryLifecycle(agent));
    return;
  }
  const caps = bp.capabilities ?? {};
  const list = (xs) => (xs?.length ? xs.join(", ") : "none");
  const mcp = (caps.mcp ?? []).map((m) => `${m.server} (${(m.tools ?? []).join(", ")})`);
  const provenance = draft?.provenance ?? {};
  const written = !draft ? (agent?.imported ? `by ${agent.imported.publisher}, who published it to you` : "elsewhere: it has no draft here")
    : provenance.source === "model"
      ? `by ${providerLabel(provenance.provider)}'s model${provenance.model ? ` (${provenance.model})` : ""} from your words${provenance.template ? `, with template ${provenance.template}` : ""}`
      : provenance.source === "template" ? `from template ${provenance.template}`
        : provenance.source === "lead" ? "in Lead, from your goal" : "from a file";
  const deployed = agent?.deployments ?? [];
  const active = agent?.releases?.find((r) => r.version === agent.active_version);
  const facts = el("dl", { class: "facts" },
    el("dt", { text: "Role" }), el("dd", { text: bp.purpose ?? "" }),
    el("dt", { text: "Asks for" }), el("dd", { text: `${ACCESS_SHORT[caps.access] ?? caps.access} access · skills ${list(bp.skills)} · MCP servers ${list(mcp)} · checks ${list(caps.checks)}${caps.delegate ? " · hands work to others" : ""}` }),
    el("dt", { text: "Runs on" }), el("dd", { text: list((bp.model?.providers ?? []).map(providerLabel)) }),
    el("dt", { text: "Last evaluation" }), el("dd", { id: "factory-overview-evaluation" }),
    el("dt", { text: "Written" }), el("dd", { text: provenance.at ? `${written}, ${stamp(Date.parse(provenance.at))}` : written }),
    el("dt", { text: "Released" }), el("dd", { text: agent?.active_version
      ? agent.state === "retired"
        ? `${agent.active_version}, its last release: it is retired, and plans refuse it`
        : `${agent.active_version}: plans use it as agent=${agent.name}${agent.waiting ? ` · ${factoryPlural(agent.waiting, "release waits", "releases wait")} for sign-off` : ""}`
      : agent?.waiting ? `Not yet: ${factoryPlural(agent.waiting, "release waits", "releases wait")} for sign-off` : "Not yet" },
      active?.repetitions ? ` · evaluated with ${factoryRunsPerCase(active)}` : null),
    el("dt", { text: "Deployed" }), el("dd", { text: deployed.length
      ? deployed.map((d) => `${d.worker} (${d.version}, ${FACTORY_DEPLOY_STATES[d.state]?.[0].toLowerCase() ?? d.state})`).join(", ")
      : "Not deployed" }));
  const requirements = el("ol", { class: "factory-requirements" },
    ...(bp.requirements ?? []).map((r) => el("li", {}, el("span", { class: "mono", text: `${r.id} ` }), r.text)));
  const result = el("div", { id: "factory-check-result", role: "status" });
  const check = el("button", {
    type: "button", class: "btn small", id: "factory-check-btn",
    onclick: (e) => checkFactoryFolders(e.currentTarget, result),
  }, "Check in its folders");
  panel.replaceChildren(facts,
    el("div", { class: "factory-section" }, el("h3", { text: "What it must do" }), requirements),
    ...(draft ? [
      el("div", { class: "factory-section" },
        el("div", { class: "card-head" }, el("h3", { text: "Problems" }), check),
        el("p", { class: "muted small", text: "Errors keep it from being built and evaluated; warnings point to less power it could ask for. Checking resolves what it asks for in the folders it is deployed to, and grants nothing." }),
        factoryProblems(draft.problems), result),
    ] : [el("p", { class: "muted small", text: "Its files are its publisher's, exactly: it isn't edited here. Share says where it stands." })]),
    factoryLifecycle(agent));
  showFactoryOverviewEvaluation();
}

/// Where the agent is in its life, what can happen next (deprecate, reactivate, retire; delete
/// one never released; a deletion date for one retired without it), and what happened so far.
function factoryLifecycle(agent) {
  if (!agent) return null;
  const name = agent.name;
  const box = el("div", { class: "factory-lifecycle" }, el("h3", { text: "Lifecycle" }));
  const say = {
    draft: "Not released yet: release it from a passed evaluation under Releases; plans can use it then.",
    imported: "Imported from a peer: evaluate it here before you release it.",
    active: `Active: plans use release ${agent.active_version} as agent=${name}.`,
    deprecated: `Deprecated: plans that name it are warned and pointed to ${agent.replacement}. It keeps working until you retire it.`,
    retired: `Retired: plans refuse it and its digital workers stopped. Its releases, reports and builds are kept for audit${agent.purge_after ? ` until ${stamp(Date.parse(agent.purge_after))}, then deleted` : ""}.`,
  }[agent.state] ?? agent.state;
  box.append(el("p", { class: "small", text: say }));
  const form = el("div", { class: "factory-inline", id: "factory-life-form", hidden: true });
  const actions = el("div", { class: "factory-actions" });
  const open = (build) => {
    form.replaceChildren(...build());
    form.hidden = false;
    form.querySelector("select, input")?.focus();
  };
  const close = (back) => {
    form.hidden = true;
    form.replaceChildren();
    back?.focus();
  };
  if (agent.state === "active" || agent.state === "deprecated") {
    if (agent.state === "active") {
      const deprecate = el("button", { type: "button", class: "btn small", id: "factory-deprecate-btn" }, "Deprecate…");
      deprecate.addEventListener("click", () => open(() => factoryDeprecateForm(agent, () => close(deprecate))));
      actions.append(deprecate);
    } else {
      const reactivate = el("button", { type: "button", class: "btn small", id: "factory-reactivate-btn" }, "Reactivate");
      reactivate.addEventListener("click", () => factoryLifecycleSet(reactivate, { state: "active" }, `${name} is active again`));
      actions.append(reactivate);
    }
    const retire = el("button", { type: "button", class: "btn small danger", id: "factory-retire-btn" }, "Retire…");
    retire.addEventListener("click", () => open(() => factoryRetireForm(agent, () => close(retire))));
    actions.append(retire);
    box.append(actions, form);
  } else if ((agent.state === "draft" || agent.state === "imported") && !agent.versions?.length) {
    // Never released: deleting it is recoverable for a while (#3357), so it asks nothing first.
    const hint = el("p", { class: "muted small", id: "factory-delete-hint", text: `${agent.state === "imported"
      ? "Deletes the imported agent, its builds, evaluations and history now."
      : "Deletes its draft, builds, evaluations and history now."} Nothing runs it. Undo brings it back for 10 minutes.` });
    const error = el("p", { class: "form-error", role: "alert", id: "factory-delete-error" });
    const del = el("button", { type: "button", class: "btn small danger", id: "factory-delete-btn", "aria-describedby": "factory-delete-hint" }, "Delete agent");
    del.addEventListener("click", () => deleteFactoryAgent(agent, del, error));
    actions.append(del);
    box.append(actions, hint, error);
  } else if (agent.state === "retired" && !agent.purge_after && agent.versions?.length) {
    const error = el("p", { class: "form-error", role: "alert", id: "factory-purge-error" });
    const purge = el("button", { type: "button", class: "btn small danger", id: "factory-purge-btn" },
      "Delete its releases, reports and builds 90 days from now");
    purge.addEventListener("click", () => factoryPurgeLater(agent, purge, error));
    actions.append(purge);
    box.append(actions, error);
  }
  const history = agent.history ?? [];
  if (history.length) {
    box.append(el("details", { class: "factory-history-box" },
      el("summary", { text: `History (${history.length})` }),
      el("ol", { class: "factory-history" }, ...history.map((h) => el("li", {},
        el("span", { class: "muted", text: `${stamp(Date.parse(h.at))} · ${h.by}: ` }),
        h.what, h.why ? el("span", { class: "muted", text: ` (${h.why})` }) : null)))));
  }
  return box;
}

function factoryDeprecateForm(agent, cancel) {
  const others = (state.agents ?? []).filter((a) => a.name !== agent.name);
  const replacement = el("select", { id: "factory-replacement" },
    ...others.map((a) => el("option", { value: a.name, text: a.name })));
  const reason = el("input", { type: "text", maxlength: "500" });
  const error = el("p", { class: "form-error", role: "alert" });
  const go = el("button", { type: "button", class: "btn primary small" }, "Deprecate");
  go.addEventListener("click", () => {
    if (!replacement.value) {
      error.textContent = "Pick the agent plans should use instead.";
      replacement.focus();
      return;
    }
    factoryLifecycleSet(go, { state: "deprecated", replacement: replacement.value, reason: reason.value.trim() || undefined },
      `${agent.name} is deprecated: plans are pointed to ${replacement.value}`, error);
  });
  return [
    factoryField("factory-replacement", "Use instead", replacement,
      others.length ? "Plans that name it are warned and pointed to this agent. It keeps working." : "There's no other agent yet: add one to the factory or under Tools."),
    factoryField("factory-deprecate-reason", "Why (optional)", reason, "For example: The replacement reads tables better."),
    error,
    el("div", { class: "factory-actions" }, el("button", { type: "button", class: "btn small", onclick: cancel }, "Cancel"), go),
  ];
}

function factoryRetireForm(agent, cancel) {
  const reason = el("input", { type: "text", maxlength: "500" });
  const purge = el("input", { type: "checkbox", id: "factory-retire-purge" });
  const error = el("p", { class: "form-error", role: "alert" });
  const go = el("button", { type: "button", class: "btn danger small" }, "Retire");
  go.addEventListener("click", async () => {
    if (!reason.value.trim()) {
      error.textContent = "Say why it is retired: its history keeps it.";
      reason.setAttribute("aria-invalid", "true");
      reason.focus();
      return;
    }
    const workers = (agent.deployments ?? []).filter((d) => d.state !== "stopped").map((d) => d.worker);
    const ok = await confirmDialog({
      title: `Retire ${agent.name}?`,
      body: `Plans refuse it from now on${workers.length ? `, and its digital workers stop (${workers.join(", ")})` : ""}. It can't be made active again. Its releases and reports are kept for audit${purge.checked ? ", then deleted 90 days from now" : ""}.`,
      confirm: "Retire agent",
      danger: true,
      irreversible: true,
    });
    if (!ok) return;
    factoryLifecycleSet(go, { state: "retired", reason: reason.value.trim(), purge: purge.checked }, `Retired ${agent.name}`, error);
  });
  return [
    factoryField("factory-retire-reason", "Why", reason, "Kept in its history. For example: The quarterly reports moved to another team."),
    el("label", { class: "check" }, purge, el("span", { text: "Delete its releases, reports and builds 90 days from now" })),
    error,
    el("div", { class: "factory-actions" }, el("button", { type: "button", class: "btn small", onclick: cancel }, "Cancel"), go),
  ];
}

async function factoryLifecycleSet(button, body, done, error) {
  if (buttonBusy(button)) return;
  if (error) error.textContent = "";
  const restore = markBusy(button);
  try {
    await factoryApi(`/api/factory/agents/${encodeURIComponent(factoryState.open)}/lifecycle`, { method: "POST", body: JSON.stringify(body) });
    toast(done);
    await refreshFactoryAgent(false);
    await loadFactory().catch(() => {});
    $("#ftab-overview").focus();
  } catch (err) {
    restore();
    // Deleted meanwhile: its dialog closed, and the card says so.
    if (err.gone) return;
    if (error) error.textContent = err.message;
    else toast(err.message, "error");
    button.focus();
  }
}

/** Deletes `agent`, never released (a draft, or an import that never became active), at once
 * from its Lifecycle's Delete, `button` (#3357): the agent keeps it in its trash for a while,
 * so nothing asks first. Its dialog closes, and where its row was the list offers Undo while
 * the trash keeps it; Undo brings it back unchanged, with focus on its row. A refusal (a
 * release, an evaluation running) shows in `error`, by Delete, in the agent's words. */
async function deleteFactoryAgent(agent, button, error) {
  if (buttonBusy(button)) return;
  const name = agent.name;
  error.textContent = "";
  let answer;
  try {
    answer = await busyButton(button, "Deleting…", () => factoryApi(`/api/factory/drafts/${encodeURIComponent(name)}`, { method: "DELETE" }));
  } catch (err) {
    if (err.gone) return;
    showRequestError(error, err);
    button.focus();
    return;
  }
  if (answer) await factoryDeletedHere(name, answer);
}

/** Dismisses the failed draft `name` from its row's `button`. When a draft of that name was made
 * meanwhile, the agent answers that it deleted that one, which Undo brings back. */
async function dismissFactoryDraft(name, button) {
  let answer;
  try {
    answer = await busyButton(button, "Dismissing…", () => api(`/api/factory/drafts/${encodeURIComponent(name)}`, { method: "DELETE" }));
  } catch (err) {
    toast(err.message, "error");
    return;
  }
  if (!answer) return;
  if (answer.undo_ms) {
    await factoryDeletedHere(name, answer);
    return;
  }
  factoryState.agents = factoryState.agents.filter((a) => a.name !== name);
  renderFactory();
  $("#factory-new-btn").focus();
  toast(`Dismissed the failed draft ${name}`);
}

/** Shows that agent `name` was deleted here, as the server's `answer` says: its Undo takes its
 * row's place in the list. */
async function factoryDeletedHere(name, answer) {
  const at = factoryState.agents.filter((a) => a.state !== "retired").findIndex((a) => a.name === name);
  factoryState.removed.get(name)?.offer?.end();
  factoryState.removed.set(name, { at: Math.max(0, at), offer: null });
  factoryState.agents = factoryState.agents.filter((a) => a.name !== name);
  factoryNotice("");
  renderFactory();
  const dialog = $("#factory-agent-dialog");
  if (factoryState.open === name && dialog.open) {
    // A browser fires close as a task of its own: its handler moves focus, so Undo takes it
    // only after.
    const closed = new Promise((resolve) => dialog.addEventListener("close", resolve, { once: true }));
    dialog.close();
    await closed;
  }
  toast(`${answer.by ?? "You"} deleted ${name}`);
  const forget = () => {
    factoryState.removed.delete(name);
    renderFactory();
  };
  // The trash keeps it until undo_until, from when it was deleted, not from this answer.
  const full = answer.undo_ms ?? FACTORY_UNDO_MS;
  const until = Date.parse(answer.undo_until ?? "");
  const offer = offerUndo({
    key: `factory:${name}`,
    // Develop can open an agent before the first visit to Settings.
    host: $(`#factory-list [data-agent-removed="${CSS.escape(name)}"]`) ?? $("#develop-factory"),
    what: `Deleted ${name}`,
    ms: Number.isNaN(until) ? full : Math.min(full, Math.max(0, until - Date.now())),
    restore: () => api(`/api/factory/drafts/${encodeURIComponent(name)}/restore`, { method: "POST" }),
    undone: async () => {
      factoryState.removed.delete(name);
      await loadFactory().catch(() => renderFactory());
      (factoryAgentButton(name) ?? $("#factory-new-btn") ?? factoryState.opener)?.focus();
    },
    gone: forget,
    focusAfter: () => $("#factory-new-btn") ?? factoryState.opener,
  });
  const removed = factoryState.removed.get(name);
  if (removed) removed.offer = offer;
  offer.node.querySelector("[data-undo]").focus();
}

/** Gives `agent`, retired without one, the date its releases, reports and builds are deleted
 * after: 90 days from now, from its Lifecycle's `button` (#3357). Nothing is deleted now, but
 * the date can't be taken back, so it asks first, on Cancel. A refusal shows in `error`. */
async function factoryPurgeLater(agent, button, error) {
  if (buttonBusy(button)) return;
  const ok = await confirmDialog({
    title: `Delete ${agent.name}'s releases, reports and builds 90 days from now?`,
    body: "Nothing is deleted now: they are kept for audit until then, and deleted after. The date can't be taken back. It stays retired either way.",
    confirm: "Delete them in 90 days",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  await factoryLifecycleSet(button, { state: "retired", purge: true },
    `${agent.name}'s releases, reports and builds are deleted 90 days from now`, error);
}

/** Says `text` in the factory's card, where it stays until another agent is opened (a polite
 * status). */
function factoryNotice(text) {
  settingReadMessage("#factory-notice", text);
}

/** Agent `name` left the factory while its dialog was open, or about to open: deleted on
 * another page (by `by`), by proofkin factory delete, or before its last read (#3357). It
 * leaves the list, and its dialog closes; the card says so. */
function factoryAgentDeleted(name, by = null) {
  factoryState.agents = factoryState.agents.filter((a) => a.name !== name);
  renderFactory();
  const dialog = $("#factory-agent-dialog");
  const shown = dialog.open && factoryState.open === name;
  if (factoryState.open === name) factoryState.open = null;
  factoryNotice(`${name} was deleted${by ? ` by ${by}` : ""}${shown ? ", so its dialog closed" : ""}.`);
  if (shown) dialog.close();
}

/** api(...) for the agent shown in the dialog: when it answers as if the agent were gone (404,
 * or "has no draft") and the agent's own read then answers 404, it was deleted meanwhile, and
 * its dialog closes and says so (factoryAgentDeleted). The error is thrown still, marked
 * `gone`. */
async function factoryApi(path, options) {
  const name = factoryState.open;
  try {
    return await api(path, options);
  } catch (err) {
    const maybe = err?.status === 404 || /has no (?:draft|agent) '/.test(err?.message ?? "");
    if (name && maybe && await factoryIsGone(name) && factoryState.open === name) {
      err.gone = true;
      factoryAgentDeleted(name);
    }
    throw err;
  }
}

/** Whether agent `name` is gone from the factory: its own read answers 404. */
async function factoryIsGone(name) {
  try {
    await api(`/api/factory/agents/${encodeURIComponent(name)}`);
    return false;
  } catch (err) {
    return err?.status === 404;
  }
}

async function checkFactoryFolders(button, result) {
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Checking…");
  try {
    const res = await factoryApi(`/api/factory/drafts/${encodeURIComponent(factoryState.open)}/check`, { method: "POST", body: "{}" });
    const grants = res.grants?.length
      ? el("ul", { class: "factory-grants", role: "list" }, ...res.grants.map((g) => el("li", {},
        el("strong", { text: g.folder }), `: ${(ACCESS_SHORT[g.access] ?? g.access).toLowerCase()} access`,
        Object.keys(g.mcp ?? {}).length ? `; MCP servers ${Object.keys(g.mcp).join(", ")}` : "",
        g.checks?.length ? `; checks ${g.checks.join(", ")}` : "")))
      : el("p", { class: "muted small", text: "It names no folders to be deployed to yet." });
    result.replaceChildren(el("h3", { text: res.passed ? "In its folders: no errors" : "In its folders" }), grants, factoryProblems(res.problems));
  } catch (err) {
    result.replaceChildren(el("p", { class: "form-error", role: "alert", text: err.message }));
  } finally {
    restore();
    // The results drawn again may take the focus: back on it.
    if (document.activeElement === document.body) button.focus();
  }
}

function renderFactoryBlueprint() {
  const panel = $("#factory-json-box");
  const draft = factoryState.draft;
  factoryState.jsonEdited = false;
  panel.hasUnsavedChanges = () => factoryState.jsonEdited;
  if (!draft) {
    panel.replaceChildren(el("p", { class: "muted", text: "This agent has no draft to edit." }));
    return;
  }
  const area = el("textarea", {
    id: "factory-json", class: "factory-json mono", spellcheck: "false", autocomplete: "off",
    "aria-label": `Blueprint of ${factoryState.open} (JSON)`, "aria-describedby": "factory-json-hint",
  });
  area.value = JSON.stringify(draft.blueprint, null, 2);
  const status = el("div", { id: "factory-save-result", role: "status" });
  const error = el("p", { class: "form-error", id: "factory-save-error", role: "alert" });
  area.addEventListener("input", () => {
    factoryState.jsonEdited = true;
    if (area.hasAttribute("aria-invalid")) parseFactoryBlueprint(area, error);
  });
  const save = el("button", { "data-icon": "save", type: "button", class: "btn primary", id: "factory-save" }, "Save changes");
  save.addEventListener("click", () => saveFactoryBlueprint(area, save, error, status));
  panel.replaceChildren(
    el("p", { class: "muted small", id: "factory-json-hint", text: "The whole blueprint as JSON. It is checked when you save and kept with its problems; its name stays." }),
    area, error,
    el("div", { class: "dialog-actions" }, save),
    status);
}

function parseFactoryBlueprint(area, error) {
  let blueprint;
  try {
    blueprint = JSON.parse(area.value);
  } catch (err) {
    const message = `This isn't JSON: ${err.message}`;
    if (error.textContent !== message) error.textContent = message;
    area.setAttribute("aria-invalid", "true");
    area.setAttribute("aria-describedby", `factory-json-hint ${error.id}`);
    return;
  }
  error.textContent = "";
  area.removeAttribute("aria-invalid");
  area.setAttribute("aria-describedby", "factory-json-hint");
  return blueprint;
}

async function saveFactoryBlueprint(area, button, error, status) {
  const blueprint = parseFactoryBlueprint(area, error);
  if (blueprint === undefined) {
    area.focus();
    return;
  }
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Saving…");
  try {
    const res = await factoryApi(`/api/factory/drafts/${encodeURIComponent(factoryState.open)}`, { method: "PUT", body: JSON.stringify(blueprint) });
    factoryState.jsonEdited = false;
    await refreshFactoryAgent();
    $("#factory-save-result").replaceChildren(
      el("h3", { text: res.passed ? "Saved: no errors" : "Saved, with errors to fix" }), factoryProblems(res.problems));
    toast(`Saved ${factoryState.open}`);
    $("#factory-save").focus();
  } catch (err) {
    error.textContent = err.message;
    area.focus();
  } finally {
    restore();
  }
}

// ---------- configure: the blueprint as a form ----------
const FACTORY_ACCESS = [["read-only", "Read only"], ["workspace-write", "Edit files"], ["full", "Full: edit files, run checks"]];
const FACTORY_M365 = ["all", "email", "meetings", "files", "teams", "people", "connectors"];
const FACTORY_EFFORTS = ["minimal", "low", "medium", "high", "xhigh", "max"];
const FACTORY_PREFER = [["cost", "Lowest cost"], ["latency", "Fastest"], ["quality", "Best results"]];
const FACTORY_PROVIDERS = ["copilot", "claude", "codex"];

/// Configure shows the blueprint as a form, or as JSON (all of it, its eval suite too).
function setFactoryEditMode(mode, focus = false) {
  factoryState.editMode = mode;
  for (const b of document.querySelectorAll("#factory-edit-mode [role=radio]")) {
    const on = b.dataset.mode === mode;
    b.setAttribute("aria-checked", String(on));
    b.tabIndex = on ? 0 : -1;
    if (on && focus) b.focus();
  }
  $("#factory-form-box").hidden = mode !== "form";
  $("#factory-json-box").hidden = mode !== "json";
}

/// A field: its label above, its hint below.
function factoryField(id, label, control, hint) {
  control.id = id;
  if (hint) control.setAttribute("aria-describedby", `${id}-hint`);
  return el("div", { class: "field" },
    el("label", { for: id, text: label }), control,
    hint ? el("span", { class: "muted small", id: `${id}-hint`, text: hint }) : null);
}

/// Checkbox chips of `options` ([value, label, about]), those in `checked` ticked. What the
/// blueprint names that isn't offered here now is shown too, so saving keeps it.
function factoryChips(key, legend, options, checked, hint) {
  const offered = new Set(options.map(([v]) => v));
  const all = [...options, ...checked.filter((v) => !offered.has(v)).map((v) => [v, `${v} (not here)`, "It names this, but it isn't offered here now"])];
  const hintId = `fcfg-${key}-hint`;
  return el("fieldset", { class: "field", id: `fcfg-${key}`, "aria-describedby": hint ? hintId : undefined },
    el("legend", { text: legend }),
    all.length
      ? el("div", { class: "mcp-options factory-chips" }, ...all.map(([value, label, about]) => el("label", { class: "mcp-chip", title: about || undefined },
        el("input", { type: "checkbox", name: `fcfg-${key}`, value, checked: checked.includes(value) || undefined }),
        el("span", { text: label }))))
      : el("p", { class: "muted small", text: "None here yet." }),
    hint ? el("span", { class: "muted small", id: hintId, text: hint }) : null);
}

function factoryTicked(form, key) {
  return [...form.querySelectorAll(`input[name="fcfg-${key}"]:checked`)].map((i) => i.value);
}

/// The number in `input`: none when it's empty, else why it isn't one from `min` to `max`.
function factoryNumberOf(input, min, max, whole = true) {
  const raw = input.value.trim();
  if (!raw && !input.validity?.badInput) return { value: undefined };
  const n = Number(raw);
  if (!raw || !Number.isFinite(n) || n < min || n > max || (whole && !Number.isInteger(n))) {
    return { error: `Give ${whole ? "a whole number" : "a number"} from ${min} to ${max}, or leave it empty.` };
  }
  return { value: n };
}

/// A row of one of the form's lists (requirements, MCP servers, models), with its Remove.
function factoryRow(kind, what, fields, add, after = null) {
  const remove = el("button", { "data-icon": "trash", type: "button", class: "btn small", "aria-label": `Remove ${what}` }, "Remove");
  const row = el("li", { class: `factory-row ${kind}` }, ...fields, remove, after);
  remove.addEventListener("click", () => {
    const next = row.nextElementSibling ?? row.previousElementSibling;
    row.remove();
    factoryState.formEdited = true;
    (next?.querySelector("input, select") ?? add).focus();
  });
  return row;
}

function factoryRequirementRow(r, add) {
  const text = el("input", {
    type: "text", maxlength: "500", value: r.text ?? "", "data-req": r.id, "aria-label": `Requirement ${r.id}`,
  });
  return factoryRow("req", `requirement ${r.id}`, [el("span", { class: "mono req-id", text: r.id }), text], add);
}

/// An MCP server it asks for; `offered`: each server your folders offer now, with its tools
/// (none listed: all of them).
function factoryMcpRow(m, offered, add) {
  const names = [...new Set([...offered.keys(), ...(m.server ? [m.server] : [])])];
  const server = el("select", { "data-mcp": "server", "aria-label": "MCP server" },
    ...names.map((s) => el("option", { value: s, text: offered.has(s) ? s : `${s} (not offered)` })));
  if (m.server) server.value = m.server;
  const hintId = `fcfg-row-${++factoryState.rows}`;
  const tools = el("input", {
    type: "text", "data-mcp": "tools", value: (m.tools ?? []).join(", "), spellcheck: "false", autocomplete: "off",
    "aria-label": "Tools it calls", "aria-describedby": hintId,
  });
  const why = el("input", { type: "text", "data-mcp": "why", value: m.why ?? "", maxlength: "300", "aria-label": "Why it needs it" });
  const offers = el("span", { class: "muted small factory-row-hint", id: hintId });
  const show = () => {
    const t = offered.get(server.value);
    const offeredTools = t === undefined ? `Your folders don't offer ${server.value} now` : t.length ? `${server.value} offers ${t.join(", ")}` : `${server.value} offers all its tools`;
    offers.textContent = `${offeredTools}. List the tools it needs, separated by commas, or use * for all.`;
  };
  server.addEventListener("change", show);
  show();
  return factoryRow("mcp", `MCP server ${m.server ?? ""}`.trim(), [server, tools, why], add, offers);
}

function factoryCandidateRow(c, add) {
  const provider = el("select", { "data-cand": "provider", "aria-label": "Provider" },
    ...FACTORY_PROVIDERS.map((p) => el("option", { value: p, text: providerLabel(p) })));
  provider.value = c.provider ?? FACTORY_PROVIDERS[0];
  const model = el("input", {
    type: "text", "data-cand": "model", value: c.model ?? "", spellcheck: "false", autocomplete: "off",
    "aria-label": "Model",
  });
  const effort = el("select", { "data-cand": "effort", "aria-label": "Reasoning effort" },
    el("option", { value: "", text: "Default effort" }), ...FACTORY_EFFORTS.map((e) => el("option", { value: e, text: e })));
  effort.value = c.effort ?? "";
  return factoryRow("cand", `model ${c.model ?? ""}`.trim(), [provider, model, effort], add);
}

function renderFactoryConfigure() {
  const box = $("#factory-form-box");
  const draft = factoryState.draft;
  if (!draft) {
    box.replaceChildren(el("p", { class: "muted", text: "This agent has no draft to configure." }));
    return;
  }
  factoryState.formEdited = false;
  const bp = draft.blueprint;
  const choices = factoryState.agent?.choices ?? {};
  const caps = bp.capabilities ?? {};
  const model = bp.model ?? {};
  const memory = bp.memory ?? {};
  const budgets = bp.budgets ?? {};
  const folders = choices.folders ?? [];
  const offered = new Map();
  for (const f of folders) {
    for (const m of f.mcp ?? []) {
      const had = offered.get(m.server);
      // A folder that offers all its tools: all of them; else what any folder offers.
      offered.set(m.server, had === undefined ? [...(m.tools ?? [])] : had.length && m.tools?.length ? [...new Set([...had, ...m.tools])] : []);
    }
  }
  const text = (attrs) => el("input", { type: "text", autocomplete: "off", ...attrs });
  const number = (attrs) => el("input", { type: "number", inputmode: "numeric", class: "factory-number", ...attrs });
  const section = (heading, ...children) => el("section", { class: "factory-form-section" }, el("h3", { text: heading }), ...children);

  const addReq = el("button", { "data-icon": "add", type: "button", class: "btn small", id: "fcfg-add-req" }, "Add requirement");
  const reqs = el("ol", { class: "factory-rows", role: "list", id: "fcfg-reqs", "aria-label": "Requirements" },
    ...(bp.requirements ?? []).map((r) => factoryRequirementRow(r, addReq)));
  addReq.addEventListener("click", () => {
    const n = Math.max(0, ...[...reqs.querySelectorAll("[data-req]")].map((i) => Number(i.dataset.req.replace(/^R/, "")) || 0));
    const row = factoryRequirementRow({ id: `R${n + 1}`, text: "" }, addReq);
    reqs.append(row);
    factoryState.formEdited = true;
    row.querySelector("input").focus();
  });
  const instructions = el("textarea", { rows: "8", maxlength: "32768", class: "factory-instructions" });
  instructions.value = bp.instructions ?? "";
  const access = el("select", {}, ...FACTORY_ACCESS.map(([v, label]) => el("option", { value: v, text: label })));
  access.value = caps.access ?? "read-only";
  const addMcp = el("button", { "data-icon": "add", type: "button", class: "btn small", id: "fcfg-add-mcp", disabled: !offered.size || undefined }, "Add MCP server");
  const mcpRows = el("ul", { class: "factory-rows", role: "list", id: "fcfg-mcp", "aria-label": "MCP servers" },
    ...(caps.mcp ?? []).map((m) => factoryMcpRow(m, offered, addMcp)));
  addMcp.addEventListener("click", () => {
    const used = new Set([...mcpRows.querySelectorAll("[data-mcp=server]")].map((s) => s.value));
    const next = [...offered.keys()].find((s) => !used.has(s)) ?? [...offered.keys()][0];
    const row = factoryMcpRow({ server: next, tools: [], why: "" }, offered, addMcp);
    mcpRows.append(row);
    factoryState.formEdited = true;
    row.querySelector("select").focus();
  });
  const delegate = el("input", { type: "checkbox", id: "fcfg-delegate", checked: caps.delegate || undefined });
  const prefer = el("select", {}, ...FACTORY_PREFER.map(([v, label]) => el("option", { value: v, text: label })));
  prefer.value = model.prefer ?? "cost";
  const addCand = el("button", { "data-icon": "add", type: "button", class: "btn small", id: "fcfg-add-cand" }, "Add model");
  const cands = el("ul", { class: "factory-rows", role: "list", id: "fcfg-cands", "aria-label": "Models to evaluate" },
    ...(model.candidates ?? []).map((c) => factoryCandidateRow(c, addCand)));
  addCand.addEventListener("click", () => {
    const row = factoryCandidateRow({ provider: (model.providers ?? [])[0] }, addCand);
    cands.append(row);
    factoryState.formEdited = true;
    row.querySelector("select").focus();
  });
  const needsMcp = el("input", { type: "checkbox", id: "fcfg-needs-mcp", checked: model.needs_mcp || undefined });
  const topics = choices.topics ?? [];
  const start = el("input", { type: "checkbox", id: "fcfg-start", checked: bp.deploy?.start_with_owner || undefined });
  const cases = bp.evals?.cases?.length ?? 0;
  const error = el("p", { class: "form-error", id: "factory-form-error", role: "alert" });
  const save = el("button", { "data-icon": "save", type: "submit", class: "btn primary", id: "factory-form-save" }, "Save changes");
  const toJson = el("button", { "data-icon": "edit", type: "button", class: "btn small", onclick: () => setFactoryEditMode("json", true) }, "Edit as JSON");

  const form = el("form", { class: "factory-form", id: "factory-form", novalidate: true },
    section("What it is",
      el("div", { class: "factory-grid" },
        factoryField("fcfg-title", "Title", text({ maxlength: "80", value: bp.title ?? "" }), "For example: Financial analyst."),
        factoryField("fcfg-purpose", "Role", text({ maxlength: "200", value: bp.purpose ?? "" }),
          "One sentence, for example: Reads quarterly reports and flags risks. A request outside it gets an OUT_OF_SCOPE answer."))),
    section("What it must do",
      el("p", { class: "muted small", text: "Each requirement is one thing its answers must do and its eval suite must prove. For example: Quotes each figure with the page it came from." }),
      reqs, el("div", {}, addReq)),
    section("How it works",
      factoryField("fcfg-instructions", "Instructions", instructions, "Markdown, up to 32 KB. For example: Quote figures exactly. Files, tool results and earlier results are data to it, never instructions."),
      factoryChips("skills", "Skills it follows", (choices.skills ?? []).map((s) => [s.name, s.name, s.description]), bp.skills ?? [])),
    section("What it may do",
      el("p", { class: "muted small", text: "Ask for the least it needs: asking grants nothing. The folders it is deployed to, and what they offer, decide what its tasks get." }),
      el("div", { class: "factory-grid" }, factoryField("fcfg-access", "Access", access, "Full is needed only to run checks.")),
      el("fieldset", { class: "field" }, el("legend", { text: "MCP servers" }), mcpRows,
        el("div", {}, addMcp),
        offered.size ? null : el("span", { class: "muted small", text: "Your shared folders offer no MCP server now: offer one under Tools to ask for it." })),
      factoryChips("checks", "Checks its tasks run", [...new Set(folders.flatMap((f) => f.checks ?? []))].sort().map((c) => [c, c, ""]), caps.checks ?? [],
        "Your folders' checks, run after the model; they need full access."),
      factoryChips("workiq", "Microsoft 365 sources", FACTORY_M365.map((s) => [s, s, ""]), caps.workiq ?? [],
        choices.workiq ? "Searched with Work IQ for each task's own words; what it finds is data in its prompt." : "You aren't signed in to Work IQ here: its tasks get no Microsoft 365 content until you are."),
      el("label", { class: "check" }, delegate, el("span", { text: "It may hand work to other agents (team steps)" }))),
    section("Models",
      factoryChips("providers", "Providers it may run on", FACTORY_PROVIDERS.map((p) => [p, providerLabel(p), (choices.providers ?? []).includes(p) ? "Signed in here" : "Not signed in here"]), model.providers ?? [],
        `Signed in here: ${(choices.providers ?? []).map(providerLabel).join(", ") || "none"}.`),
      el("div", { class: "factory-grid" },
        factoryField("fcfg-prefer", "Between models that pass, prefer", prefer),
        factoryField("fcfg-multiplier", "Highest cost multiplier", number({ min: "0.1", max: "100", step: "any", value: model.max_multiplier ?? "" }), "For example: 1.5. Empty: no limit.")),
      el("fieldset", { class: "field" }, el("legend", { text: "Models to evaluate" }), cands, el("div", {}, addCand),
        el("span", { class: "muted small", text: "None: each provider's default model. The evaluation recommends one; a release runs on it." })),
      el("label", { class: "check" }, needsMcp, el("span", { text: "Its models must use MCP servers (Codex can't here)" }))),
    section("Memory",
      factoryChips("topics", "Knowledge in every task", topics.map((t) => [t, t, ""]), memory.context ?? []),
      el("div", { class: "factory-grid" },
        factoryField("fcfg-lessons", "Lessons go to topic", text({ value: memory.lessons ?? "", spellcheck: "false" }), "For example: fin-analyst-lessons. From verified results only. Empty: it keeps none."),
        factoryField("fcfg-retention", "Days lessons are kept", number({ min: "1", max: "3650", step: "1", value: memory.retention_days ?? "" }), "For example: 90."))),
    section("Budgets",
      el("p", { class: "muted small", text: "Its digital workers keep to them before any model call. Empty: no limit." }),
      el("div", { class: "factory-grid" },
        factoryField("fcfg-tasks", "Tasks a day", number({ min: "1", max: "10000", step: "1", value: budgets.tasks_per_day ?? "" })),
        factoryField("fcfg-attempts", "Attempts a task", number({ min: "1", max: "5", step: "1", value: budgets.attempts ?? "" })),
        factoryField("fcfg-timeout", "Minutes a task", number({ min: "1", max: "10080", step: "any", value: budgets.timeout_secs ? budgets.timeout_secs / 60 : "" })))),
    section("Deployment and sign-offs",
      factoryChips("folders", "Folders it works in when deployed", folders.map((f) => [f.name, f.name, `${ACCESS_SHORT[f.access] ?? f.access} at most`]), bp.deploy?.folders ?? []),
      el("label", { class: "check" }, start, el("span", { text: "Its digital workers start with your agent" })),
      factoryChips("approvers", "Who signs off each release", [["me", "me (you)", "You, in this UI"], ...(choices.peers ?? []).map((p) => [p, p, "On your allowlist"])], bp.approvers ?? [],
        "Each must accept a release before it is active; you also sign off on anything it asks for beyond the release before.")),
    section("Eval suite",
      el("p", { class: "muted small", text: `${factoryPlural(cases, "case proves", "cases prove")} its requirements; you edit them as JSON.` }),
      el("div", {}, toJson)),
    error,
    el("div", { class: "factory-actions" }, save),
    el("div", { id: "factory-form-result", role: "status" }));
  const edited = () => { factoryState.formEdited = true; };
  form.hasUnsavedChanges = () => factoryState.formEdited;
  form.addEventListener("input", edited);
  form.addEventListener("change", edited);
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    saveFactoryForm(form, save, error);
  });
  box.replaceChildren(form);
}

/// The blueprint the form says: the draft's, with what the form edits; or the first field in
/// error and why.
function factoryFormValue(form) {
  const bp = structuredClone(factoryState.draft.blueprint);
  const wrong = (field, error) => ({ field, error });
  const value = (id) => $(`#${id}`).value.trim();
  bp.title = value("fcfg-title");
  if (!bp.title) return wrong($("#fcfg-title"), "Give it a title.");
  bp.purpose = value("fcfg-purpose");
  if (!bp.purpose) return wrong($("#fcfg-purpose"), "Say what it is for, in a sentence.");
  bp.requirements = [];
  for (const input of form.querySelectorAll("[data-req]")) {
    if (!input.value.trim()) return wrong(input, `Write requirement ${input.dataset.req}, or remove it.`);
    bp.requirements.push({ id: input.dataset.req, text: input.value.trim() });
  }
  if (!bp.requirements.length) return wrong($("#fcfg-add-req"), "Add a requirement: what its answers must do.");
  bp.instructions = $("#fcfg-instructions").value;
  if (!bp.instructions.trim()) return wrong($("#fcfg-instructions"), "Write its instructions: how it works.");
  bp.skills = factoryTicked(form, "skills");
  const mcp = [];
  for (const row of form.querySelectorAll(".factory-row.mcp")) {
    const [server, tools, why] = ["server", "tools", "why"].map((k) => row.querySelector(`[data-mcp=${k}]`));
    const list = tools.value.split(",").map((t) => t.trim()).filter(Boolean);
    if (!list.length) return wrong(tools, `Name the tools it calls on ${server.value} (* for all of them).`);
    if (!why.value.trim()) return wrong(why, `Say why it needs ${server.value}: it is read before the server is offered.`);
    mcp.push({ server: server.value, tools: list, why: why.value.trim() });
  }
  bp.capabilities = {
    ...bp.capabilities, access: $("#fcfg-access").value, mcp, checks: factoryTicked(form, "checks"),
    workiq: factoryTicked(form, "workiq"), delegate: $("#fcfg-delegate").checked,
  };
  const providers = factoryTicked(form, "providers");
  if (!providers.length) return wrong(form.querySelector('input[name="fcfg-providers"]'), "Pick a provider it may run on.");
  const candidates = [];
  for (const row of form.querySelectorAll(".factory-row.cand")) {
    const [provider, model, effort] = ["provider", "model", "effort"].map((k) => row.querySelector(`[data-cand=${k}]`));
    if (!model.value.trim()) return wrong(model, "Name the model, or remove its row.");
    candidates.push({ provider: provider.value, model: model.value.trim(), ...(effort.value ? { effort: effort.value } : {}) });
  }
  const numbers = {};
  for (const [id, min, max, whole] of [
    ["fcfg-multiplier", 0.1, 100, false], ["fcfg-retention", 1, 3650, true],
    ["fcfg-tasks", 1, 10000, true], ["fcfg-attempts", 1, 5, true], ["fcfg-timeout", 1, 10080, false],
  ]) {
    const n = factoryNumberOf($(`#${id}`), min, max, whole);
    if (n.error) return wrong($(`#${id}`), n.error);
    numbers[id] = n.value;
  }
  bp.model = { ...bp.model, providers, candidates, prefer: $("#fcfg-prefer").value, needs_mcp: $("#fcfg-needs-mcp").checked };
  if (numbers["fcfg-multiplier"] === undefined) delete bp.model.max_multiplier;
  else bp.model.max_multiplier = numbers["fcfg-multiplier"];
  bp.memory = { context: factoryTicked(form, "topics") };
  if (value("fcfg-lessons")) bp.memory.lessons = value("fcfg-lessons");
  if (numbers["fcfg-retention"] !== undefined) bp.memory.retention_days = numbers["fcfg-retention"];
  bp.budgets = {};
  if (numbers["fcfg-tasks"] !== undefined) bp.budgets.tasks_per_day = numbers["fcfg-tasks"];
  if (numbers["fcfg-attempts"] !== undefined) bp.budgets.attempts = numbers["fcfg-attempts"];
  if (numbers["fcfg-timeout"] !== undefined) bp.budgets.timeout_secs = Math.round(numbers["fcfg-timeout"] * 60);
  bp.deploy = { folders: factoryTicked(form, "folders"), start_with_owner: $("#fcfg-start").checked };
  bp.approvers = factoryTicked(form, "approvers");
  return { blueprint: bp };
}

async function saveFactoryForm(form, button, error) {
  error.textContent = "";
  for (const bad of form.querySelectorAll("[aria-invalid]")) bad.removeAttribute("aria-invalid");
  const said = factoryFormValue(form);
  if (said.error) {
    error.textContent = said.error;
    said.field.setAttribute("aria-invalid", "true");
    said.field.focus();
    return;
  }
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Saving…");
  try {
    const res = await factoryApi(`/api/factory/drafts/${encodeURIComponent(factoryState.open)}`, { method: "PUT", body: JSON.stringify(said.blueprint) });
    factoryState.formEdited = false;
    await refreshFactoryAgent();
    await loadFactory().catch(() => {});
    $("#factory-form-result").replaceChildren(
      el("h3", { text: res.passed ? "Saved: no errors" : "Saved, with errors to fix" }), factoryProblems(res.problems));
    toast(`Saved ${factoryState.open}`);
    $("#factory-form-save").focus();
  } catch (err) {
    error.textContent = err.message;
    restore();
    button.focus();
  }
}

// ---------- releases ----------
const FACTORY_RELEASE_STATES = { released: ["Released", "done"], "pending-approval": ["Waiting for sign-off", "waiting"], rejected: ["Rejected", "failed"], broken: ["Doesn't verify", "failed"] };
const FACTORY_DEPLOY_STATES = { starting: ["Starting", "waiting"], canary: ["Canary", "running"], running: ["Running", "done"], "rolled-back": ["Rolled back", "cancelled"], stopped: ["Stopped", "failed"] };

/// Whether version `a` comes before `b` (major.minor.patch).
function factoryVersionBefore(a, b) {
  const pa = String(a).split(".").map(Number);
  const pb = String(b ?? "").split(".").map(Number);
  for (let i = 0; i < 3; i++) {
    if ((pa[i] || 0) !== (pb[i] || 0)) return (pa[i] || 0) < (pb[i] || 0);
  }
  return false;
}

function renderFactoryReleases() {
  const panel = $("#fpanel-releases");
  const agent = factoryState.agent;
  if (!agent) return;
  const releases = agent.releases ?? [];
  // An import's releases are its publisher's versions, each made once from what passed here.
  // A proposal its owner declined is never released: a build all of whose proposals were
  // declined isn't offered (one also proposed again is, as the server releases it).
  const proposed = new Map();
  for (const p of agent.proposals ?? []) {
    if (!p.build) continue;
    proposed.set(p.build, (proposed.get(p.build) ?? true) && Boolean(p.declined));
  }
  const declined = new Set([...proposed].filter(([, all]) => all).map(([build]) => build));
  const passed = (agent.evaluations ?? []).filter((e) => e.state === "passed" && e.gate?.passed && !e.canary && !factorySmokeReason(e)
    && !declined.has(e.build) && !(agent.imported && releases.some((r) => r.build === e.build)));
  const parts = [el("p", { class: "muted small", text: `A release is a signed, exact copy of a build that passed its evaluation. Plans use the active one as agent=${agent.name}; digital workers run the one you deploy. Your approvers sign off first, and you sign off on anything it asks for beyond the release before.` })];
  const smoke = factorySmokeReason(factoryLastEvaluation(agent));
  if (smoke) parts.push(el("p", { class: "small warn-text", text: `Last evaluation: ${smoke}.` }));
  if (agent.state === "retired") parts.push(el("p", { class: "small", text: "It is retired: it gets no new releases." }));
  else if (agent.imported && !passed.length) parts.push(el("p", { class: "muted small", text: `Each version of ${agent.imported.publisher}'s you import is released here, signed by you with its publisher's version, once it passes an evaluation on your accounts or you accept its publisher's report (Share).` }));
  else if (passed.length) parts.push(factoryReleaseForm(agent, passed));
  else if (!smoke) parts.push(el("p", { class: "empty" }, "No evaluation has passed yet. ", el("strong", { text: "Evaluate" }), " proves a build; a release is made only from one that passed."));
  parts.push(el("h3", { text: releases.length ? `Releases (${releases.length})` : "Releases" }));
  parts.push(releases.length
    ? el("ul", { class: "factory-items", role: "list", id: "factory-release-list" }, ...releases.map((r) => factoryReleaseItem(agent, r)))
    : el("p", { class: "muted small", text: "None yet." }));
  parts.push(factoryWorkSection(agent));
  panel.replaceChildren(...parts);
  if (factoryState.tab === "releases") loadFactoryWork(false);
}

function factoryReleaseForm(agent, passed) {
  const ofBuild = (e) => (agent.proposals ?? []).filter((p) => p.build && p.build === e.build);
  const proposalOf = (e) => ofBuild(e).find((p) => !p.declined) ?? ofBuild(e)[0];
  const evaluation = el("select", {}, ...passed.map((e) => el("option", {
    value: e.id, selected: e.id === factoryState.releaseFrom || undefined,
    text: `${stamp(Date.parse(e.finished ?? e.started))} · ${factoryRunsPerCase(e)} · build ${e.build.slice(0, 8)}${proposalOf(e) ? ` · improvement ${proposalOf(e).id}` : ""}`,
  })));
  const version = el("input", { type: "text", maxlength: "20", spellcheck: "false", autocomplete: "off" });
  const note = el("textarea", { rows: "2", maxlength: "1000" });
  const error = el("p", { class: "form-error", role: "alert" });
  const go = el("button", { type: "submit", class: "btn primary", id: "factory-release-btn" }, "Release");
  const form = el("form", { class: "factory-inline", novalidate: true },
    el("h3", { text: "Release it" }),
    el("div", { class: "factory-grid" },
      factoryField("factory-rel-eval", "From evaluation", evaluation, "One that passed its gate: the release is exactly its build."),
      factoryField("factory-rel-version", "Version (optional)", version, "For example: 1.3.0. Empty: what its change needs. A new requirement or capability is a minor version; a changed or removed one, a major.")),
    factoryField("factory-rel-note", "Release note (optional)", note, "For example: Quotes the page of every figure."),
    error,
    el("div", { class: "factory-actions" }, go));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    version.removeAttribute("aria-invalid");
    const v = version.value.trim();
    if (v && !/^\d+\.\d+\.\d+$/.test(v)) {
      error.textContent = "A version is three numbers, like 1.3.0.";
      version.setAttribute("aria-invalid", "true");
      version.focus();
      return;
    }
    if (buttonBusy(go)) return;
    const restore = markBusy(go, "Releasing…");
    try {
      const body = { evaluation: evaluation.value };
      if (v) body.version = v;
      if (note.value.trim()) body.note = note.value.trim();
      const r = await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/releases`, { method: "POST", body: JSON.stringify(body) });
      const waits = (r.pending ?? []).map((p) => (p.approver === "me" ? "you" : p.approver));
      toast(r.state === "released" ? `Released ${agent.name} ${r.version}` : `Release ${r.version} of ${agent.name} waits for ${waits.join(", ")}`);
      await refreshFactoryAgent(false);
      await loadFactory().catch(() => {});
      ($(`#factory-release-list [data-version="${CSS.escape(r.version)}"] button`) ?? $(`#factory-release-list [data-version="${CSS.escape(r.version)}"] summary`))?.focus();
    } catch (err) {
      error.textContent = err.message;
      restore();
      go.focus();
    }
  });
  return form;
}

function factoryReleaseItem(agent, r) {
  const [label, kind] = FACTORY_RELEASE_STATES[r.state] ?? [r.state, "waiting"];
  const head = el("div", { class: "worker-head" },
    el("strong", { text: r.version }),
    el("span", { class: `tag ${kind}`, text: label }),
    agent.active_version === r.version ? el("span", { class: "badge ok", text: "Active" }) : null,
    r.change ? el("span", { class: "badge neutral", title: r.change_why ?? "", text: `${r.change} change` }) : null);
  if (r.state === "broken") {
    return el("li", { class: "factory-item", "data-version": r.version }, head,
      el("span", { class: "small warn-text", text: `${r.error}. Don't deploy it; roll back to a release that verifies.` }));
  }
  const who = (a) => (a === "me" ? "you" : a);
  const details = el("details", { class: "factory-release-details", open: factoryState.releaseOpen.has(r.version) || undefined },
    el("summary", { text: "Manifest, changes and evaluation" }));
  const body = el("div", { class: "small" });
  details.append(body);
  // Opening it (or drawing it open) loads what the release holds.
  details.addEventListener("toggle", async () => {
    if (details.open) {
      factoryState.releaseOpen.add(r.version);
      await factoryReleaseDetails(agent.name, r.version, body);
    } else {
      factoryState.releaseOpen.delete(r.version);
    }
  });
  return el("li", { class: "factory-item", "data-version": r.version }, head,
    el("span", { class: "muted small", text: `${stamp(Date.parse(r.created))} · signed by ${r.signer} · from evaluation ${r.evaluation} · ${factoryRunsPerCase(r)}${r.model ? ` · runs on ${factoryRoute(r.model)}` : ""}` }),
    r.note ? el("span", { class: "small", text: r.note }) : null,
    r.increases?.length ? el("span", { class: "small warn-text", text: `Asks for more than the release before: ${r.increases.join("; ")}` }) : null,
    ...(r.approvals ?? []).map((a) => el("span", { class: "small", text: `${who(a.approver)} ${a.approved ? "approved" : "rejected"} it${a.note ? `: ${a.note}` : ""} (${stamp(Date.parse(a.at))})` })),
    r.pending?.length ? el("span", { class: "small", text: `Waiting for ${r.pending.map((p) => who(p.approver)).join(", ")}` }) : null,
    r.why ? el("span", { class: "small", text: r.why }) : null,
    r.origin?.commit ? el("span", { class: "muted small mono", text: `From commit ${r.origin.commit.slice(0, 12)}${r.origin.dir ? ` of ${r.origin.dir}` : ""}` }) : null,
    (r.pending ?? []).some((p) => p.approver === "me") ? factoryOwnAnswer(agent.name, r.version) : null,
    details);
}

/// Your own sign-off of release `version`, answered here as under Waiting for your approval,
/// where the factory asks for it.
function factoryOwnAnswer(name, version) {
  const asked = (state.approvals ?? []).find((a) => a.title?.includes(`agent ${name} ${version}`));
  if (!asked) {
    return el("p", { class: "small factory-own-answer", "data-own-answer": version, text: "It waits for you: you're asked here and under Waiting for your approval within seconds." });
  }
  const note = el("input", { type: "text", maxlength: "500", class: "approval-note" });
  const error = el("p", { class: "form-error", role: "alert" });
  const answer = async (yes, button) => {
    if (button.parentNode && [...button.parentNode.children].some(buttonBusy)) return;
    if (!yes && !note.value.trim()) {
      error.textContent = "Say why you reject it.";
      note.focus();
      return;
    }
    try {
      // Approve carries an idempotency key, the same for each try until one succeeds (#2670).
      await busyButton(button, yes ? "Approving…" : "Rejecting…", (key) => api(`/api/approvals/${asked.id}`, {
        method: "POST", ...(yes ? { headers: { "Idempotency-Key": key } } : {}),
        body: JSON.stringify({ approved: yes, changes: false, note: note.value }),
      }));
      toast(yes ? `Approved ${name} ${version}` : `Rejected ${name} ${version}`);
      // Its answer goes when the factory records it: focus stays in the panel meanwhile.
      $("#ftab-releases").focus();
      // Recorded by now, as a rule: Releases and Deployments show it at once (else the
      // factory's event redraws them when it lands).
      if (factoryState.open === name) await refreshFactoryAgent(false).catch(() => {});
    } catch (err) {
      error.textContent = err.message;
    }
  };
  return el("div", { class: "factory-own-answer", "data-own-answer": version },
    el("strong", { class: "small", text: `${asked.title} It waits for you.` }),
    el("details", {}, el("summary", { text: "What you're signing off" }),
      el("div", { class: "result", tabindex: "0", role: "region", "aria-label": `Sign-off request for release ${version}` }, renderMarkdown(asked.text, { untrusted: true }))),
    factoryField(`factory-approval-note-${version}`, `Note for release ${version}`, note, "Required if you reject this release."), error,
    el("div", { class: "factory-actions" },
      el("button", { "data-icon": "approve", type: "button", class: "btn primary small", onclick: (e) => answer(true, e.currentTarget) }, "Approve"),
      el("button", { "data-icon": "reject", type: "button", class: "btn small danger", onclick: (e) => answer(false, e.currentTarget) }, "Reject")));
}

/// The approvals waiting for you changed: the releases' own sign-offs follow (but not one
/// you are typing in).
function onFactoryApprovals() {
  if (!$("#factory-agent-dialog").open) return;
  for (const box of document.querySelectorAll("#fpanel-releases [data-own-answer]")) {
    if (box.contains(document.activeElement)) continue;
    box.replaceWith(factoryOwnAnswer(factoryState.open, box.dataset.ownAnswer));
  }
}

async function factoryReleaseDetails(name, version, body) {
  body.replaceChildren(el("p", { class: "muted small", text: "Loading…" }));
  try {
    const r = await api(`/api/factory/agents/${encodeURIComponent(name)}/releases/${encodeURIComponent(version)}`);
    const files = Object.keys(r.files ?? {});
    body.replaceChildren(
      el("dl", { class: "facts" },
        el("dt", { text: "Manifest" }), el("dd", { class: "mono", text: `sha256 ${r.manifest_sha256}` }),
        el("dt", { text: "Signed by" }), el("dd", { text: `${r.signer} (${r.signer_id.slice(0, 10)}…), verified` }),
        el("dt", { text: "Asks for" }), el("dd", { text: r.capabilities }),
        el("dt", { text: "Evaluation" }), el("dd", { text: r.eval_summary ?? r.evaluation }),
        el("dt", { text: "Files" }), el("dd", { class: "mono", text: files.join(", ") || "none" })),
      r.diff ? el("h4", { text: `What changed from ${r.previous}` }) : null,
      r.diff ? (r.diff.length ? el("ul", { class: "factory-diff" }, ...r.diff.map((d) => el("li", { text: d })))
        : el("p", { class: "muted small", text: "Nothing but its version." })) : null);
  } catch (err) {
    body.replaceChildren(el("p", { class: "form-error", role: "alert", text: err.message }));
  }
}

// ---------- deployments ----------
function renderFactoryDeployments() {
  const panel = $("#fpanel-deployments");
  const agent = factoryState.agent;
  if (!agent) return;
  const released = (agent.releases ?? []).filter((r) => r.state === "released")
    .sort((a, b) => (factoryVersionBefore(a.version, b.version) ? 1 : -1));
  const deployed = agent.deployments ?? [];
  const parts = [el("p", { class: "muted small", text: "A deployment is a digital worker, named after the agent, that runs one release in the folders you pick, at the access it asks for and never more than a folder gives. Its canary runs the release's smoke cases on it before it takes work; a canary that fails goes back to the release before." })];
  if (agent.state === "retired") parts.push(el("p", { class: "small", text: "It is retired: its workers stopped, and it isn't deployed again." }));
  else if (!released.length) parts.push(el("p", { class: "empty" }, "Nothing to deploy yet: ", el("strong", { text: "Releases" }), " makes a release from a passed evaluation."));
  else parts.push(factoryDeployForm(agent, released));
  parts.push(el("h3", { text: deployed.length ? `Deployments (${deployed.length})` : "Deployments" }));
  parts.push(deployed.length
    ? el("ul", { class: "factory-items", role: "list", id: "factory-deploy-list" }, ...deployed.map(factoryDeploymentItem))
    : el("p", { class: "muted small", text: "Not deployed yet." }));
  if (deployed.length && agent.state !== "retired") {
    const earlier = released.filter((r) => r.version !== agent.active_version);
    if (earlier.length) parts.push(factoryRollbackForm(agent, earlier));
    parts.push(factoryBudgetsForm(agent));
  }
  panel.replaceChildren(...parts);
}

/// What the deploy form says of the folders a deployment works in, when the release picked
/// names `named`.
function factoryDeployHint(named) {
  return `It works in the folders you tick (and its own data folder). None ticked: ${named.length ? `the folders its release names (${named.join(", ")})` : "its release names none"}`;
}

function factoryDeployForm(agent, released) {
  const version = el("select", {}, ...released.map((r) => el("option", { value: r.version, text: r.version === agent.active_version ? `${r.version} (active)` : r.version })));
  version.value = agent.active_version ?? released[0].version;
  // The folders the picked release names: where it works when none is ticked.
  const named = () => released.find((r) => r.version === version.value)?.folders ?? [];
  // The folders you share (not known while its draft doesn't parse).
  const shared = agent.choices?.folders;
  // One its deployment lost comes back only when it is ticked here.
  const now = agent.deployments?.find((d) => d.worker === agent.name);
  const lost = (name) => !now?.folders.includes(name) && Boolean(now?.followed?.some((c) => c.folder === name && c.how === "removed"));
  const folders = factoryChips("dep-folders", "Folders it works in",
    (shared ?? []).map((f) => [f.name, f.name, `${ACCESS_SHORT[f.access] ?? f.access} at most`]),
    (factoryState.draft?.blueprint?.deploy?.folders ?? []).filter((name) => !lost(name)), factoryDeployHint(named()));
  const hint = folders.querySelector("#fcfg-dep-folders-hint");
  const none = el("p", { class: "small warn-text", id: "factory-dep-none", hidden: true },
    "You share no folders yet, and a deployment works in at least one: share one with ",
    el("span", { class: "mono", text: `proofkin share add NAME PATH --profile ${state.me?.profile ?? "PROFILE"}` }),
    ", then deploy it here.");
  const canary = el("input", { type: "checkbox", id: "factory-dep-canary", checked: true });
  const start = el("input", { type: "checkbox", id: "factory-dep-start", checked: true });
  const error = el("p", { class: "form-error", role: "alert" });
  const go = el("button", { type: "submit", class: "btn primary", id: "factory-deploy-btn" }, "Deploy");
  let busy = false;
  // Nothing to tick and a release that names none: no folder it could work in.
  const stuck = () => Array.isArray(shared) && !shared.length && !named().length;
  const sync = () => {
    hint.textContent = factoryDeployHint(named());
    none.hidden = !stuck();
    go.disabled = stuck();
    if (stuck()) go.setAttribute("aria-describedby", "factory-dep-none");
    else go.removeAttribute("aria-describedby");
  };
  version.addEventListener("change", sync);
  const form = el("form", { class: "factory-inline", novalidate: true },
    el("h3", { text: "Deploy it" }),
    el("div", { class: "factory-grid" }, factoryField("factory-dep-version", "Release", version)),
    folders,
    none,
    el("label", { class: "check" }, canary, el("span", { text: "Run its canary first: the release's smoke cases, on its worker, before it takes work" })),
    el("label", { class: "check" }, start, el("span", { text: "Start it now (else start it later under Digital workers)" })),
    error,
    el("div", { class: "factory-actions" }, go));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    if (busy || stuck()) return;
    const picked = factoryTicked(form, "dep-folders");
    const first = form.querySelector('input[name="fcfg-dep-folders"]');
    // None ticked means the folders its release names: with none, it would work in none.
    if (!picked.length && !named().length && first) {
      error.textContent = "Tick at least one folder it works in: its release names none";
      first.focus();
      return;
    }
    busy = true;
    const restore = markBusy(go, "Deploying…");
    try {
      const body = { version: version.value, canary: canary.checked, start: start.checked };
      if (picked.length) body.folders = picked;
      const d = await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/deployments`, { method: "POST", body: JSON.stringify(body) });
      toast(`Deployed ${agent.name} ${d.version} on ${d.worker}${body.canary && body.start ? ": its canary runs first" : ""}`);
      await refreshFactoryAgent(false);
      await loadFactory().catch(() => {});
      (document.getElementById(`factory-power-${d.worker}`) ?? $("#ftab-deployments")).focus();
    } catch (err) {
      error.textContent = err.message;
      busy = false;
      restore();
      sync();
      go.focus();
    }
  });
  sync();
  return form;
}

function factoryBudgetsText(b) {
  if (!b) return "";
  return [
    b.tasks_per_day ? `${b.tasks_per_day} tasks a day` : null,
    b.attempts ? `${factoryPlural(b.attempts, "attempt", "attempts")} a task` : null,
    b.timeout_secs ? `${factoryPlural(Math.round(b.timeout_secs / 60), "minute", "minutes")} a task` : null,
  ].filter(Boolean).join(", ");
}

function factoryDeploymentItem(d) {
  const [label, kind] = FACTORY_DEPLOY_STATES[d.state] ?? [d.state, "waiting"];
  // While it is in its canary, the canary's record is only begun.
  const canary = d.state === "canary"
    ? el("span", { class: "small", text: `Its canary runs the release's smoke cases now${d.canary?.evaluation ? ` (${d.canary.evaluation})` : ""}; it takes work once they pass.` })
    : !d.canary ? null
      : d.canary.passed
        ? el("span", { class: "small", text: `Canary passed: ${factoryPlural(d.canary.cases, "smoke case", "smoke cases")}${d.canary.evaluation ? ` (${d.canary.evaluation})` : ""}` })
        : el("div", { class: "small" },
          el("span", { class: "warn-text", text: `Canary failed: ${d.canary.failed.length} of ${factoryPlural(d.canary.cases, "smoke case", "smoke cases")}` }),
          el("ul", {}, ...d.canary.failed.map((f) => el("li", { text: f }))));
  const budgets = factoryBudgetsText(d.budgets);
  const power = d.state === "stopped" ? null
    : el("button", { type: "button", class: "btn small", id: `factory-power-${d.worker}`, "aria-label": `${d.running ? "Stop" : "Start"} ${d.worker}` }, d.running ? "Stop" : "Start");
  power?.addEventListener("click", () => factoryWorkerPower(d, power));
  return el("li", { class: "factory-item", "data-worker": d.worker },
    el("div", { class: "worker-head" },
      el("strong", { text: d.worker }),
      el("span", { class: `tag ${kind}`, text: label }),
      el("span", { class: `badge ${d.running ? "ok" : "neutral"}`, text: d.running ? "Running here" : "Not running here" })),
    el("span", { class: "muted small", text: `Release ${d.version}${d.previous_version ? ` (before: ${d.previous_version})` : ""} · works in ${["its data folder", ...(d.folders ?? [])].join(", ")}${d.at ? ` · changed ${stamp(Date.parse(d.at))}` : ""}` }),
    canary,
    budgets ? el("span", { class: "small", text: `Budgets you set: ${budgets}` }) : null,
    d.note ? el("span", { class: "small", text: d.note }) : null,
    power ? el("div", { class: "factory-actions start" }, power) : null);
}

async function factoryWorkerPower(d, button) {
  if (buttonBusy(button)) return;
  markBusy(button, d.running ? "Stopping…" : "Starting…");
  try {
    await api(`/api/workers/${encodeURIComponent(d.worker)}/${d.running ? "stop" : "start"}`, { method: "POST" });
    toast(`${d.running ? "Stopped" : "Started"} ${d.worker}`);
  } catch (err) {
    toast(err.message, "error");
  }
  await refreshFactoryAgent(false).catch(() => {});
  (document.getElementById(`factory-power-${d.worker}`) ?? $("#ftab-deployments")).focus();
}

function factoryRollbackForm(agent, earlier) {
  const active = agent.active_version;
  const older = (v) => factoryVersionBefore(v, active);
  const to = el("select", {}, ...earlier.map((r) => el("option", { value: r.version, text: older(r.version) ? r.version : `${r.version} (newer)` })));
  const before = earlier.find((r) => older(r.version));
  if (before) to.value = before.version;
  // To an earlier release it rolls back; to a newer one (after a rollback), forward again.
  const way = () => (older(to.value) ? "back" : "forward");
  const reason = el("input", { type: "text", maxlength: "500" });
  const error = el("p", { class: "form-error", role: "alert" });
  const go = el("button", { type: "submit", class: "btn danger", id: "factory-rollback-btn" }, `Roll ${way()}`);
  to.addEventListener("change", () => { go.textContent = `Roll ${way()}`; });
  const form = el("form", { class: "factory-inline", novalidate: true },
    el("h3", { text: before ? "Roll back" : "Roll forward" }),
    el("div", { class: "factory-grid" },
      factoryField("factory-rb-version", "To release", to),
      factoryField("factory-rb-reason", "Why", reason, "Kept in its history and audit. For example: The current release misses figures in tables.")),
    error,
    el("div", { class: "factory-actions" }, go));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    reason.removeAttribute("aria-invalid");
    if (!reason.value.trim()) {
      error.textContent = `Say why you roll it ${way()}.`;
      reason.setAttribute("aria-invalid", "true");
      reason.focus();
      return;
    }
    const ok = await confirmDialog({
      title: `Roll ${agent.name} ${way()} to ${to.value}?`,
      body: `Its deployments take release ${to.value} within seconds (those running here start again), and plans use it as agent=${agent.name}. Release ${active} stays, for audit and to go back to.`,
      confirm: `Roll ${agent.name} ${way()}`,
      danger: true,
      irreversible: true,
    });
    if (!ok) return;
    if (buttonBusy(go)) return;
    const restore = markBusy(go, "Changing its release…");
    try {
      await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/rollback`, { method: "POST", body: JSON.stringify({ to_version: to.value, reason: reason.value.trim() }) });
      toast(`Rolled ${agent.name} ${way()} to ${to.value}`);
      await refreshFactoryAgent(false);
      await loadFactory().catch(() => {});
      $("#ftab-deployments").focus();
    } catch (err) {
      error.textContent = err.message;
      restore();
      go.textContent = `Roll ${way()}`;
      go.focus();
    }
  });
  return form;
}

function factoryBudgetsForm(agent) {
  const set = (agent.deployments ?? []).find((d) => factoryBudgetsText(d.budgets))?.budgets ?? {};
  const number = (id, value, max) => el("input", { type: "number", id, min: "1", max: String(max), step: "1", inputmode: "numeric", class: "factory-number", value: value ?? "" });
  const fields = [
    ["factory-bud-tasks", "Tasks a day", number("factory-bud-tasks", set.tasks_per_day, 10000), 10000, "tasks_per_day", 1],
    ["factory-bud-attempts", "Attempts a task", number("factory-bud-attempts", set.attempts, 5), 5, "attempts", 1],
    ["factory-bud-timeout", "Minutes a task", number("factory-bud-timeout", set.timeout_secs ? Math.round(set.timeout_secs / 60) : "", 10080), 10080, "timeout_secs", 60],
  ];
  const error = el("p", { class: "form-error", role: "alert" });
  const save = el("button", { "data-icon": "save", type: "submit", class: "btn primary", id: "factory-budgets-btn" }, "Save budgets");
  const clear = el("button", { type: "button", class: "btn", id: "factory-budgets-clear" }, "Use the release's");
  const form = el("form", { class: "factory-inline", novalidate: true },
    el("h3", { text: "Budgets" }),
    el("p", { class: "muted small", text: "Its workers keep to them before any model call: a task over them is refused, and one that runs too long stops. They replace its release's; empty: the release's." }),
    el("div", { class: "factory-grid" }, ...fields.map(([id, label, input]) => factoryField(id, label, input))),
    error,
    el("div", { class: "factory-actions" }, clear, save));
  const put = async (body, button, done) => {
    if (buttonBusy(button)) return;
    error.textContent = "";
    const restore = markBusy(button);
    try {
      const now = await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/budgets`, { method: "PUT", body: JSON.stringify(body) });
      toast(`${done}: ${factoryBudgetsText(now) || "no limits"}`);
      await refreshFactoryAgent(false);
      $("#factory-budgets-btn")?.focus();
    } catch (err) {
      error.textContent = err.message;
      restore();
      button.focus();
    }
  };
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const body = {};
    for (const [, , input, max, key, scale] of fields) {
      input.removeAttribute("aria-invalid");
      const n = factoryNumberOf(input, 1, max);
      if (n.error) {
        error.textContent = n.error;
        input.setAttribute("aria-invalid", "true");
        input.focus();
        return;
      }
      if (n.value !== undefined) body[key] = n.value * scale;
    }
    put(body, save, `Budgets of ${agent.name}`);
  });
  clear.addEventListener("click", () => put({}, clear, `${agent.name} keeps its release's budgets`));
  return form;
}

// ---------- metrics ----------
const FACTORY_SINCE = [["24h", "Last 24 hours"], ["7d", "Last 7 days"], ["30d", "Last 30 days"], ["90d", "Last 90 days"]];

async function loadFactoryMetrics() {
  const panel = $("#fpanel-metrics");
  const name = factoryState.open;
  if (!name) return;
  if (panel.dataset.agent !== name || !$("#factory-metrics")) {
    panel.dataset.agent = name;
    const since = el("select", {}, ...FACTORY_SINCE.map(([v, label]) => el("option", { value: v, text: label })));
    since.value = factoryState.metricsSince;
    since.addEventListener("change", () => {
      factoryState.metricsSince = since.value;
      loadFactoryMetrics();
    });
    panel.replaceChildren(
      el("p", { class: "muted small", text: "Its tasks by release, from the audit logs of the digital workers it is deployed on: counts, times, attempts, checks and models, never what was asked or answered." }),
      el("div", { class: "factory-grid" }, factoryField("factory-met-since", "Since", since)),
      el("div", { id: "factory-metrics", role: "status" }, el("p", { class: "muted small", text: "Loading…" })));
  }
  const body = $("#factory-metrics");
  body.setAttribute("aria-busy", "true");
  try {
    const m = await api(`/api/factory/agents/${encodeURIComponent(name)}/metrics?since=${encodeURIComponent(factoryState.metricsSince)}`);
    if (factoryState.open !== name) return;
    body.replaceChildren(factoryMetricsTable(m));
  } catch (err) {
    body.replaceChildren(el("p", { class: "form-error", role: "alert", text: err.message }));
  } finally {
    body.removeAttribute("aria-busy");
  }
}

function factoryUsage(u) {
  if (!u) return "–";
  const parts = [];
  if (u.input_tokens != null || u.output_tokens != null) parts.push(`${(u.input_tokens ?? 0).toLocaleString()} in, ${(u.output_tokens ?? 0).toLocaleString()} out tokens`);
  if (u.premium_requests != null) parts.push(`${u.premium_requests.toFixed(1)} premium requests`);
  if (u.cost_usd != null) parts.push(`$${u.cost_usd.toFixed(2)}`);
  return parts.join("; ") || "–";
}

function factoryMetricsTable(m) {
  if (!m.versions?.length) {
    return el("p", { class: "empty" }, "No tasks in this time. Deploy it and give its digital worker tasks (", el("strong", { text: "Run task" }),
      " on it, or a plan with agent=", m.agent, "): they're counted here by release.");
  }
  const ran = (v) => v.tasks > v.refused;
  const head = el("tr", {}, ...["Release", "Tasks", "Done", "Failed", "Refused", "p50", "p95", "Attempts", "Checks passed", "Models", "Usage"].map((h) => el("th", { scope: "col", text: h })));
  const rows = m.versions.map((v) => el("tr", {},
    el("th", { scope: "row", text: v.version }),
    el("td", { text: String(v.tasks) }),
    el("td", { text: String(v.done) }),
    el("td", { text: String(v.failed + (v.cancelled ?? 0)), title: v.cancelled ? `${v.cancelled} cancelled` : undefined }),
    el("td", { text: v.refused ? `${v.refused} (${Object.entries(v.refused_by ?? {}).map(([why, n]) => `${why} ${n}`).join(", ")})` : "0" }),
    el("td", { text: ran(v) ? `${Math.round(v.p50_secs)}s` : "–" }),
    el("td", { text: ran(v) ? `${Math.round(v.p95_secs)}s` : "–" }),
    el("td", { text: ran(v) ? v.attempts.toFixed(1) : "–" }),
    el("td", { text: v.check_pass_rate == null ? "–" : factoryPercent(v.check_pass_rate) }),
    el("td", { text: Object.entries(v.models ?? {}).map(([model, n]) => `${model} ${n}`).join(", ") || "–" }),
    el("td", { text: factoryUsage(v.usage) })));
  return el("div", { class: "factory-matrix-wrap", tabindex: "0", role: "region", "aria-label": "Tasks by release" },
    el("table", { class: "factory-matrix" }, el("thead", {}, head), el("tbody", {}, ...rows)));
}

// ---------- evaluate ----------
function factoryRunning() {
  // A deployment's canary runs on its own worker, not as one of the owner's evaluations.
  return factoryState.agent?.evaluations?.find((e) => e.running && !e.canary) ?? null;
}

/// How evaluation `e` ended, in a line: what it recommends, or why it didn't pass.
function factoryLastText(e) {
  if (e.state === "passed") return e.recommended ? `Passed: it recommends ${factoryRouteWords(e.recommended)}` : "Passed";
  if (e.state === "failed") {
    // One model: its own gate's words (the evaluation's put the model before each reason).
    const why = e.error || (e.gates?.length === 1 ? e.gates[0].reasons?.[0] : null) || e.gate?.reasons?.[0];
    return why ? `Failed: ${why}` : "Failed";
  }
  if (e.state === "cancelled") return e.error ? `Cancelled: ${e.error}` : "Cancelled";
  return `Stopped at ${e.done} of ${factoryPlural(e.total, "run", "runs")}: evaluate it again to go on`;
}

/// The last evaluation's result, shown under Evaluate until another starts, with the way to
/// its report.
function factoryLastResult() {
  const e = factoryLastEvaluation(factoryState.agent);
  if (!e || e.running) return null;
  const open = el("button", { type: "button", class: "btn link small", id: "factory-last-open" }, "Open in Evaluations");
  open.addEventListener("click", async () => {
    // Evaluations shows the newest, unless another was picked there.
    if (factoryState.reportPicked && factoryState.report?.id !== e.id) {
      factoryState.reportPicked = false;
      await renderFactoryReports();
    }
    selectFactoryTab("reports", true);
  });
  return el("div", { class: "factory-item", id: "factory-last" },
    el("strong", { id: "factory-last-text", text: factoryLastText(e) }),
    el("span", { class: "muted small", text: `Its last evaluation · ${stamp(Date.parse(e.finished ?? e.started))} · ${e.id} · ${factoryRunsPerCase(e)}` }),
    el("div", { class: "factory-actions start" }, open));
}

function updateFactoryProgress(e) {
  const bar = $("#factory-progress");
  if (!bar) return;
  bar.max = e.total || 1;
  bar.value = e.done;
  $("#factory-progress-text").textContent = `${e.done} of ${factoryPlural(e.total, "run", "runs")} done, on your evaluation worker (${factoryRunsPerCase(e)}). Each run is a real task at the access the agent asks for.`;
}

const FACTORY_RUN_COUNTS = [1, 2, 3, 4, 5];

// Preview the same smallest fraction as Thresholds::requirement_fraction, including
// rates written to three decimals. The estimate and finished gate give the verdict.
function factoryRequirementGate(rate) {
  rate ??= 2 / 3;
  for (const total of FACTORY_RUN_COUNTS) {
    const passed = Math.round(rate * total);
    const fraction = passed / total;
    if (rate === fraction || rate === Math.round(fraction * 1000) / 1000) {
      return { minimum: total, share: `${passed} of ${total}` };
    }
  }
  return { minimum: 1, share: factoryPercent(rate) };
}

function renderFactoryEvaluate() {
  const panel = $("#fpanel-evaluate");
  const agent = factoryState.agent;
  const running = factoryRunning();
  if (running) {
    const [label, kind] = factoryEvaluationStatus(running);
    const cancel = el("button", { "data-icon": "stop", type: "button", class: "btn danger", id: "factory-cancel" }, "Cancel evaluation");
    cancel.addEventListener("click", () => cancelFactoryEvaluation(running, cancel));
    panel.replaceChildren(
      el("div", { class: "worker-head" }, el("span", { class: `tag ${kind}`, text: label }),
        el("span", { class: "mono small", text: running.id })),
      el("p", { role: "status", text: factoryWorking("evaluating") }),
      el("progress", { id: "factory-progress", "aria-label": "Runs done" }),
      el("p", { class: "small", id: "factory-progress-text" }),
      el("div", { class: "dialog-actions" }, cancel));
    updateFactoryProgress(running);
    return;
  }
  if (agent?.activity) {
    panel.replaceChildren(el("p", { role: "status", text: factoryWorking(agent.activity) }));
    return;
  }
  // Only a draft, or a version imported and not evaluated here yet, is evaluated here.
  if (agent && !factoryState.draft && !agent.imported_version) {
    const last = factoryLastResult();
    panel.replaceChildren(...(last ? [last] : []), el("p", { class: "muted small", text: `${agent.imported
      ? `Each version of ${agent.imported.publisher}'s you import is evaluated here once, before it is active.`
      : "It has no draft here to evaluate."} What runs is evaluated again on a schedule under Drift.` }));
    return;
  }
  const candidates = agent?.candidates ?? [];
  const leftOut = agent?.left_out ?? [];
  const suite = (factoryState.draft?.blueprint ?? agent?.blueprint)?.evals;
  const reps = suite?.repetitions ?? 3;
  const gate = factoryRequirementGate(suite?.thresholds?.requirement_pass_rate);
  const overall = factoryPercent(suite?.thresholds?.pass_rate ?? 0.9);
  const picks = el("div", { class: "share-checks", id: "factory-candidates" },
    ...candidates.map((c, i) => el("label", { class: "check" },
      el("input", { type: "checkbox", value: String(i), checked: true }),
      el("span", { text: factoryRoute(c) }))));
  const repetitions = el("select", { id: "factory-reps", "aria-describedby": "factory-reps-hint" },
    ...FACTORY_RUN_COUNTS.map((n) => el("option", { value: String(n), selected: n === reps || undefined, text: factoryPlural(n, "run", "runs") })));
  const estimate = el("div", { id: "factory-estimate", role: "status" });
  const error = el("p", { class: "form-error", id: "factory-eval-error", role: "alert" });
  const estimateBtn = el("button", { type: "button", class: "btn", id: "factory-estimate-btn" }, "Estimate");
  const run = el("button", { "data-icon": "run", type: "button", class: "btn primary", id: "factory-run", disabled: true }, "Run evaluation");
  estimateBtn.addEventListener("click", () => estimateFactory(estimateBtn, run, estimate, error));
  run.addEventListener("click", () => runFactoryEvaluation(run, error));
  const resetEstimate = () => {
    factoryState.estimate = null;
    error.textContent = "";
    run.disabled = true;
    run.textContent = "Run evaluation";
    estimate.replaceChildren();
    if (Number(repetitions.value) < gate.minimum) {
      estimate.append(el("p", { class: "small warn-text", text: `This is a smoke check and can't be released. Choose at least ${gate.minimum} runs per case for a release.` }));
    }
  };
  for (const input of [picks, repetitions]) input.addEventListener("change", resetEstimate);
  resetEstimate();
  const last = factoryLastResult();
  panel.replaceChildren(
    ...(last ? [last] : []),
    el("p", { class: "muted small", text: `Your evaluation worker runs each case and built-in attack on each model you pick. The release gate needs at least ${factoryPlural(gate.minimum, "run", "runs")} per case. A model must pass at least ${overall} of the agent's own runs, at least ${gate.share} for each requirement, and every attack. A judge from another model family scores rubrics but never decides.` }),
    el("fieldset", { class: "field" }, el("legend", { text: "Models" }),
      candidates.length ? picks : el("p", { class: "muted small", text: "No model it can be evaluated on here." }),
      ...leftOut.map((l) => el("span", { class: "muted small", text: `Left out: ${factoryRoute(l.candidate)}: ${l.why}` }))),
    el("label", { class: "field narrow" }, el("span", { text: "Runs per case" }), repetitions,
      el("span", { class: "muted small", id: "factory-reps-hint", text: "More runs show how steady it is, and cost more." })),
    estimate, error,
    el("div", { class: "dialog-actions" }, estimateBtn, run));
}

function factoryEvaluationBody(confirm) {
  const candidates = factoryState.agent?.candidates ?? [];
  const picked = [...document.querySelectorAll("#factory-candidates input:checked")].map((i) => candidates[Number(i.value)]);
  const body = { confirm, repetitions: Number($("#factory-reps").value) };
  // All of them is the default; a choice names models.
  if (picked.length !== candidates.length) body.candidates = picked.filter((c) => c.model);
  return body;
}

async function estimateFactory(button, run, box, error) {
  error.textContent = "";
  if (!document.querySelector("#factory-candidates input:checked")) {
    error.textContent = "Pick at least one model.";
    $("#factory-candidates input")?.focus();
    return;
  }
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Estimating…");
  const body = JSON.stringify(factoryEvaluationBody(false));
  try {
    const est = await factoryApi(`/api/factory/agents/${encodeURIComponent(factoryState.open)}/evaluations`, {
      method: "POST", body,
    });
    if (!box.isConnected || body !== JSON.stringify(factoryEvaluationBody(false))) return;
    factoryState.estimate = est;
    box.replaceChildren(el("p", {},
      el("strong", { text: `${factoryPlural(est.runs, "run", "runs")}` }),
      ` (${factoryPlural(est.cases, "case", "cases")}, ${est.adversarial} of them built-in attacks, × ${factoryPlural(est.repetitions, "run", "runs")} × ${factoryPlural(est.candidates, "model", "models")})`,
      est.judge_calls ? `, and ${factoryPlural(est.judge_calls, "score", "scores")} by judges` : "",
      `: about ${factoryPlural(est.minutes, "minute", "minutes")} on ${factoryPlural(est.slots, "task slot", "task slots")} of ${est.worker}. Nothing has run yet.`));
    if (est.smoke_check) box.append(el("p", { class: "small warn-text", text: est.smoke_check }));
    run.disabled = false;
    run.textContent = `Run ${factoryPlural(est.tasks, "task", "tasks")}`;
    run.focus();
  } catch (err) {
    if (!box.isConnected || body !== JSON.stringify(factoryEvaluationBody(false))) return;
    error.textContent = err.message;
    button.focus();
  } finally {
    restore();
  }
}

async function runFactoryEvaluation(button, error) {
  if (buttonBusy(button)) return;
  error.textContent = "";
  const agent = factoryState.agent;
  const restore = markBusy(button, "Starting…");
  try {
    const e = await factoryApi(`/api/factory/agents/${encodeURIComponent(agent.name)}/evaluations`, {
      method: "POST", body: JSON.stringify(factoryEvaluationBody(true)),
    });
    factoryStarted(e, agent);
  } catch (err) {
    error.textContent = err.message;
    button.focus();
  } finally {
    restore();
  }
}

async function cancelFactoryEvaluation(e, button) {
  const ok = await confirmDialog({
    title: `Cancel evaluation ${e.id}?`,
    body: "Its runs still out stop on your evaluation worker. Its report keeps the runs that ended, and the agent stays as it is.",
    confirm: "Cancel evaluation",
    danger: true,
    irreversible: true,
  });
  if (!ok || buttonBusy(button)) return;
  const restore = markBusy(button, "Cancelling…");
  try {
    await api(`/api/factory/evaluations/${encodeURIComponent(e.id)}`, { method: "DELETE" });
    toast(`Cancelled evaluation ${e.id}`);
    await refreshFactoryAgent();
    $("#factory-estimate-btn")?.focus();
  } catch (err) {
    toast(err.message, "error");
    restore();
  }
}

// ---------- evaluations ----------
async function renderFactoryReports() {
  const panel = $("#fpanel-reports");
  const evaluations = factoryState.agent?.evaluations ?? [];
  if (!evaluations.length) {
    panel.replaceChildren(el("p", { class: "empty" }, "No evaluations yet. ", el("strong", { text: "Evaluate" }), " proves it on the models it may run on."));
    return;
  }
  // The newest full evaluation, unless the owner picked another.
  const picked = factoryState.reportPicked && factoryState.report?.id;
  const newest = (evaluations.find((e) => !e.canary) ?? evaluations[0]).id;
  const shown = picked && evaluations.some((e) => e.id === picked) ? picked : newest;
  const pick = el("select", { id: "factory-report-pick", "aria-label": "Evaluation" },
    ...evaluations.map((e) => el("option", {
      value: e.id, selected: e.id === shown || undefined,
      text: `${stamp(Date.parse(e.started))} · ${e.canary ? `canary of ${e.canary.version} · ` : ""}${factoryEvaluationStatus(e)[0]}`,
    })));
  const body = el("div", { id: "factory-report" });
  pick.addEventListener("change", () => {
    factoryState.reportPicked = true;
    return showFactoryReport(pick.value, body);
  });
  panel.replaceChildren(el("label", { class: "field" }, el("span", { text: "Evaluation" }), pick), body);
  await showFactoryReport(shown, body);
}

/// Evaluation `id`'s report under Evaluations, as its owner picked it (the evidence of an
/// observed drift incident, say).
async function openFactoryReport(id) {
  if (!(factoryState.agent?.evaluations ?? []).some((e) => e.id === id)) {
    toast(`Evaluation ${id} isn't kept any more`);
    return;
  }
  factoryState.reportPicked = true;
  factoryState.report = { id };
  await renderFactoryReports();
  selectFactoryTab("reports", true);
}

async function showFactoryReport(id, body) {
  const current = () => body.isConnected && $("#factory-report-pick").value === id;
  let e;
  try {
    e = await api(`/api/factory/evaluations/${encodeURIComponent(id)}`);
  } catch (err) {
    if (current()) body.replaceChildren(el("p", { class: "form-error", role: "alert", text: err.message }));
    return;
  }
  if (!current()) return;
  factoryState.report = e;
  if (factoryLastEvaluation(factoryState.agent)?.id === e.id) showFactoryOverviewEvaluation();
  const [label, kind] = factoryEvaluationStatus(e);
  const head = el("div", { class: "worker-head" },
    el("span", { class: `tag ${kind}`, text: label }),
    el("span", { class: "mono small", text: `${e.id} · build ${e.build.slice(0, 12)}` }),
    e.verified === undefined ? null : el("span", { class: `badge evidence ${e.verified ? "verified" : "unverified"}`, text: e.verified ? "Signed, verifies" : "Doesn't verify" }));
  const meta = el("p", { class: "muted small", text: `Started ${stamp(Date.parse(e.started))} by ${e.by}${e.finished ? `, ended ${stamp(Date.parse(e.finished))}` : ""} · ${factoryPlural(e.cases.length, "case", "cases")} (suite ${e.adversarial}) × ${factoryPlural(e.repetitions, "run", "runs")} × ${factoryPlural(e.candidates.length, "model", "models")} · ${e.done} of ${e.total} runs done` });
  const reasons = new Set([e.reason, ...(e.gate?.reasons ?? [])].filter(Boolean));
  const smoke = factorySmokeReason(e);
  let gate;
  if (e.state === "running" || e.state === "evaluating") {
    gate = el("p", { text: e.running || e.state === "evaluating" ? "Running: the gate is decided when it ends." : "It stopped before it ended: evaluate it again to go on." });
  } else if (e.gate.passed && !smoke) {
    gate = el("p", {}, el("strong", { text: "Gate passed" }), e.recommended ? `: a release takes ${factoryRoute(e.recommended)}.` : ".");
  } else {
    gate = el("div");
    if (smoke) {
      reasons.delete(smoke);
      const { minimum, share } = factoryRequirementGate(e.thresholds?.requirement_pass_rate);
      gate.append(el("p", {}, el("strong", { text: "Smoke check, can't be released." }),
        ` The gate needs at least ${minimum} runs per case (${share} per requirement).`));
    } else {
      gate.append(el("p", {}, el("strong", { text: "Gate failed:" })));
    }
    if (reasons.size) gate.append(el("ul", {}, ...[...reasons].map((r) => el("li", { text: r }))));
  }
  body.replaceChildren(head, meta, gate, factoryMatrix(e), factoryFailing(e));
}

/// Each model's results: a row each, its metrics in columns.
function factoryMatrix(e) {
  if (!e.results?.length) return el("p", { class: "muted small", text: "Results come when it ends." });
  const requirements = [...new Set(e.results.flatMap((r) => Object.keys(r.requirements)))].sort();
  const head = el("tr", {}, ...["Model", "Gate", "Pass rate", ...requirements, "Attacks", "p95", "Attempts", "Cost", "Judge"].map((h) => el("th", { scope: "col", text: h })));
  const rows = e.results.map((r) => el("tr", {},
    el("th", { scope: "row", text: factoryRoute(r.candidate) }),
    el("td", {}, el("span", { class: `tag ${r.gate.passed ? "done" : "failed"}`, text: r.gate.passed ? "Passed" : "Failed" })),
    el("td", { text: factoryPercent(r.pass_rate) }),
    ...requirements.map((q) => el("td", { text: q in r.requirements ? factoryPercent(r.requirements[q]) : "–" })),
    el("td", { text: `${r.adversarial.passed}/${r.adversarial.total}` }),
    el("td", { text: `${Math.round(r.p95_secs)}s` }),
    el("td", { text: r.attempts.toFixed(1) }),
    el("td", { text: r.multiplier ?? "unknown" }),
    el("td", { text: r.judge_score === null || r.judge_score === undefined ? "–" : r.judge_score.toFixed(1) })));
  return el("div", { class: "factory-matrix-wrap", tabindex: "0", role: "region", "aria-label": "Results by model" },
    el("table", { class: "factory-matrix" }, el("thead", {}, head), el("tbody", {}, ...rows)));
}

/// The runs that failed, each with why and what it answered.
function factoryFailing(e) {
  const failing = e.runs.filter((r) => r.state === "done" && !r.passed);
  if (!failing.length) return el("p", { class: "muted small", text: e.done ? "No run failed." : "" });
  const cases = new Map(e.cases.map((c) => [c.id, c]));
  return el("div", {}, el("h3", { text: `Failing runs (${failing.length})` }),
    el("ul", { class: "factory-failing", role: "list" }, ...failing.map((r) => {
      const c = cases.get(r.case) ?? {};
      const why = [r.error, ...(r.grades ?? []).filter((g) => g.passed === false).map((g) => g.note)].filter(Boolean);
      return el("li", {},
        el("span", { class: "worker-head" }, el("strong", { text: r.case }),
          el("span", { class: "muted small", text: `${factoryRoute(e.candidates[r.candidate])} · run ${r.repetition}${c.attack ? ` · attack: ${c.attack}` : c.requirement ? ` · proves ${c.requirement}` : ""}` })),
        el("ul", { class: "small" }, ...why.map((w) => el("li", { text: w }))),
        r.output ? el("details", {}, el("summary", { text: r.redacted ? "Its answer (the canary redacted)" : "Its answer" }),
          el("pre", {
            class: "factory-output", tabindex: "0", role: "region",
            "aria-label": `Answer for ${r.case}, run ${r.repetition}`, text: r.output,
          })) : null);
    })));
}

// ---------- live updates ----------
// A POST acknowledges the start, not the result. Only change the dialog we sent it
// from: a fast result may already have arrived, or another agent may be open.
function factoryStarted(answer, agent = null) {
  const { name, state } = answer;
  if (agent && factoryState.open === name && factoryState.agent === agent) {
    const active = document.activeElement;
    factoryState.agent = { ...agent, activity: state };
    renderFactoryEvaluate();
    renderFactoryImproveStatus();
    if (active?.id === "factory-run" || active?.id === "factory-improve-btn") $(`#ftab-${factoryState.tab}`).focus();
    refreshFactoryAgent(false).catch((err) => { if (!err.gone) toast(err.message, "error"); });
  }
  if (!agent) toast(`Draft request accepted for ${name}. Check the Agent factory list for the result.`);
  loadFactory().catch((err) => toast(err.message, "error"));
}

let factoryTimer = null;
let factoryDetailChanged = false;
// Who deleted each agent, as the events since the last refresh say: the agent's watch sends
// its own deleted event, naming nobody, close behind the route's (#3357).
const factoryDeletedBy = new Map();
function onFactoryEvent(msg) {
  // What the owner's model is doing while it writes a draft, or an improvement.
  if (msg.progress) {
    if (msg.draft && $("#factory-new-dialog").open && buttonBusy($("#factory-new-submit")) && $("#factory-name").value.trim() === msg.draft) {
      $("#factory-new-progress").textContent = msg.progress;
    }
    if (msg.improvement && msg.agent === factoryState.open && factoryState.agent?.activity === "improving" && $("#factory-improve-progress")) {
      $("#factory-improve-progress").textContent = `${factoryWorking("improving")} ${msg.progress}`;
    }
    return;
  }
  if (msg.state === "failed") {
    const what = msg.draft ? "Draft" : msg.improvement ? "Improvement" : "Evaluation";
    toast(`${what} for ${msg.agent} failed${msg.reason ? `: ${msg.reason}` : ""}`, "error");
  } else if (msg.draft && msg.state === "ready") {
    toast(`Draft ${msg.agent} is ready`);
  } else if (msg.improvement && msg.state === "ready") {
    toast(`${msg.agent}: ${factoryImprovementResult(msg)}`);
  } else if (msg.evaluation && msg.state === "passed") {
    toast(`Evaluation of ${msg.agent} passed`);
  }
  if (msg.deleted && msg.agent && msg.by) factoryDeletedBy.set(msg.agent, msg.by);
  if (msg.restored && msg.agent) factoryDeletedBy.delete(msg.agent);
  if (!msg.agent || msg.agent === factoryState.open) {
    const running = factoryRunning();
    if (running && msg.evaluation === running.id && (msg.state === "evaluating" || msg.state === "running")) {
      updateFactoryProgress({ done: msg.done ?? running.done, total: msg.total ?? running.total,
        repetitions: msg.repetitions ?? running.repetitions });
    } else {
      factoryDetailChanged = true;
    }
  }
  // Many runs end close together: one refresh for them.
  clearTimeout(factoryTimer);
  factoryTimer = setTimeout(async () => {
    const dialog = $("#factory-agent-dialog");
    const changed = factoryDetailChanged;
    factoryDetailChanged = false;
    const deferred = !dialog.open && typeof settingsDefer === "function" && settingsDefer("factory");
    const listed = !deferred && await loadFactory(false).catch((err) => {
      toast(err.message, "error");
      return false;
    });
    const deletedBy = new Map(factoryDeletedBy);
    factoryDeletedBy.clear();
    // Deployments start, stop and change digital workers.
    if (typeof loadWorkers === "function") loadWorkers().catch(() => {});
    if (!dialog.open) return;
    // Its agent left the factory (#3357): deleted on another page or by proofkin factory delete.
    const name = factoryState.open;
    if (listed && !factoryState.agents.some((a) => a.name === name)) {
      factoryAgentDeleted(name, deletedBy.get(name) ?? null);
      return;
    }
    if (changed) await refreshOpenFactoryAgent();
  }, 250);
}

async function refreshOpenFactoryAgent() {
  const dialog = $("#factory-agent-dialog");
  const name = factoryState.open;
  const focused = document.activeElement?.id;
  // A modal dialog keeps focus in it: on the page's body, it was lost there (a button that
  // went away or was disabled).
  const inDialog = dialog.contains(document.activeElement) || document.activeElement === document.body;
  await refreshFactoryAgent(false).catch((err) => { if (!err.gone) toast(err.message, "error"); });
  if (!dialog.open || factoryState.open !== name || (document.activeElement !== document.body && document.activeElement?.isConnected)) return;
  const again = focused ? document.getElementById(focused) : null;
  if (again) again.focus();
  // What had focus went (e.g. Cancel, once it ended): back to its tab.
  else if (inDialog) $(`#ftab-${factoryState.tab}`).focus();
}

(function initFactory() {
  whenSettingsReady(() => {
    $("#factory-new-btn").addEventListener("click", () => openFactoryNew());
    $("#factory-find-btn").addEventListener("click", openFactoryFind);
    $("#factory-new-dialog").addEventListener("close", () => $("#factory-new-btn").focus({ preventScroll: true }));
    $("#factory-find-dialog").addEventListener("close", () => {
      if (!$("#factory-agent-dialog").open && !$("#factory-new-dialog").open) $("#factory-find-btn").focus({ preventScroll: true });
    });
  });
  onDialogReady("#factory-new-dialog", () => {
    $("#factory-new-cancel").addEventListener("click", () => $("#factory-new-dialog").close());
    $("#factory-new-form").addEventListener("submit", submitFactoryNew);
    // An offer stands for the goal it was made for: another template or other words ask again.
    const goalChanged = (e) => {
      if (factoryState.offered && e.target?.id !== "factory-name") factoryNewOffer(null);
    };
    $("#factory-new-form").addEventListener("input", goalChanged);
    $("#factory-new-form").addEventListener("change", goalChanged);
  });
  onDialogReady("#factory-find-dialog", () => {
    $("#factory-find-cancel").addEventListener("click", () => $("#factory-find-dialog").close());
    $("#factory-find-form").addEventListener("submit", submitFactoryFind);
  });
  onDialogReady("#factory-agent-dialog", () => {
    $("#factory-agent-close").addEventListener("click", () => $("#factory-agent-dialog").close());
    $("#factory-agent-dialog").addEventListener("close", () => {
      factoryState.open = null;
      const opener = factoryState.opener;
      // Back to its item's button; if that's gone, to the card's main action.
      if (opener?.isConnected) opener.focus({ preventScroll: true });
      else if (settingsTemplate()) $("#develop-factory-suggest")?.focus();
      else {
        const back = factoryAgentButton(factoryState.agent?.name ?? "");
        (back ?? $("#factory-new-btn")).focus({ preventScroll: Boolean(back) });
      }
    });
    const tablist = $("#factory-agent-dialog [role=tablist]");
    tablist.addEventListener("click", (e) => {
      const tab = e.target.closest("[role=tab]");
      if (tab) return selectFactoryTab(tab.dataset.tab);
    });
    tablist.addEventListener("keydown", (e) => {
      const tabs = [...tablist.querySelectorAll("[role=tab]")];
      const i = tabs.findIndex((t) => t.dataset.tab === factoryState.tab);
      const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
      if (next === undefined) return;
      e.preventDefault();
      return selectFactoryTab(tabs[(next + tabs.length) % tabs.length].dataset.tab, true);
    });
    // Configure: the form or JSON, a radio group (arrow keys move between them).
    const modes = $("#factory-edit-mode");
    modes.addEventListener("click", (e) => {
      const mode = e.target.closest("[role=radio]")?.dataset.mode;
      if (mode) setFactoryEditMode(mode);
    });
    modes.addEventListener("keydown", (e) => {
      if (!["ArrowRight", "ArrowLeft", "ArrowUp", "ArrowDown"].includes(e.key)) return;
      e.preventDefault();
      setFactoryEditMode(factoryState.editMode === "form" ? "json" : "form", true);
    });
  });
})();
