// Connect a repository (#1396): an existing repository, the account it uses and the digital
// workers or squad that work on it, then each stage (clone, checks, skill, CI, first plan) over
// /api/repo-connect. A stage first says what it found and changes nothing; only its owner's OK
// makes its change. On Azure Repos, the CI stage offers the starter pipeline and its build
// validation (#1894) only when the repository's account may, and adds them only on the OK; when
// it may not, it says why and offers nothing. The last stage shows how well Proofkin fits the repository
// (GET /api/repos/{folder}/fit, #1893) and changes nothing. The accounts offered are the ones the
// agent offers for the URL's host, so a new host's accounts need no change here. Uses app.js's
// $, el, api, externalLink and checksDetectRow, and the workers (workerState) and squads
// (state.squads) the page has. Plain JS; text only through textContent.
"use strict";

const repoConnect = {
  opener: null,
  /// The login suggested as it opened, and the URL it is for: each lookup of that URL picks it.
  suggested: null,
  /// What the agent offers for the URL in the box (POST /api/repo-connect/accounts), and for
  /// which URL.
  offered: null,
  offeredUrl: "",
  /// The repository, workers, squad and folder each stage is asked about.
  request: null,
  /// The stages ({ id, title, state, lines }) and the one shown.
  stages: [],
  at: 0,
  /// What the shown stage found, and its check rows (checksDetectRow) for the checks stage.
  found: null,
  rows: [],
  finished: false,
  busy: false,
  /// The folder the clone stage found it in, on the first worker: the fit report's folder.
  folder: null,
  /// The fit report's stage: waiting, finding, shown or unread.
  fit: "waiting",
  /// Answers older than the last request are dropped.
  seq: 0,
};

/** The last stage's title: the fit report. */
const REPO_FIT_TITLE = "How well Proofkin fits it";

/** Each fit report status's badge class: the status is in words too, not by colour alone. */
const REPO_FIT_BADGES = {
  works_fully: "ok",
  works_partly: "neutral",
  needs_a_person: "warn",
  missing: "danger",
};

/** What each stage's OK says, and says while it runs. */
const REPO_CONNECT_OK = {
  clone: ["Clone it", "Cloning…"],
  checks: ["Save the checks", "Saving…"],
  skill: ["Save the skill", "Saving…"],
  ci: ["Open the pull request", "Opening…"],
  plan: ["Save the plan", "Saving…"],
};

/** The CI stage's OK on Azure Repos, when it offers the starter pipeline (#1894). */
const REPO_CONNECT_STARTER_OK = ["Add the pipeline", "Adding…"];

/** What each stage says while it looks. */
const REPO_CONNECT_FINDING = {
  clone: "Checking that the account reaches it…",
  checks: "Reading its build files; then your model follows build-run-discovery…",
  skill: "Your model is reading the repository's docs and build files…",
  ci: "Reading its CI files…",
  plan: "Preparing a first plan…",
};

/** How each stage's state reads in the list of stages. */
const REPO_CONNECT_STATES = {
  waiting: "Waiting",
  finding: "Looking…",
  asks: "Waits for your OK",
  nothing: "Nothing to change",
  done: "Done",
  skipped: "Skipped: nothing changed",
  failed: "Failed",
  shown: "Shown: changes nothing",
  unread: "Couldn't load it",
};

/** Opens Connect a repository on its form. `e`'s button gets focus back once it closes. */
function openRepoConnect(e, url = "", login = null) {
  prepareDialog("#repo-connect-dialog");
  repoConnect.seq += 1;
  Object.assign(repoConnect, {
    opener: e?.currentTarget ?? null, suggested: login ? { url, login } : null,
    offered: null, offeredUrl: "", request: null,
    stages: [], at: 0, found: null, rows: [], finished: false, busy: false, folder: null, fit: "waiting",
  });
  $("#repo-connect-form").reset();
  $("#repo-connect-url").value = url;
  $("#repo-connect-form").hidden = false;
  $("#repo-connect-run").hidden = true;
  $("#repo-connect-error").textContent = "";
  $("#repo-connect-choices").replaceChildren();
  const workers = repoConnectWorkers();
  $("#repo-connect-workers").replaceChildren(...(workers.length
    ? workers.map((w) => el("label", { class: "check" },
      el("input", { type: "checkbox", name: "repo-connect-worker", value: w.name }),
      el("span", { text: w.peer ? `${w.name} (your own peer)` : w.name })))
    : [el("span", { class: "muted small", text: "You have no digital workers or own peers yet: add a digital worker under Workers, or pick a squad." })]));
  const squads = typeof state === "undefined" ? [] : state.squads ?? [];
  $("#repo-connect-squad").replaceChildren(el("option", { value: "" }, "None"),
    ...squads.map((s) => {
      const count = s.members?.length ?? 0;
      return el("option", { value: s.name }, `#${s.name} (${count} member${count === 1 ? "" : "s"})`);
    }));
  $("#repo-connect-dialog").showModal();
  $("#repo-connect-url").focus();
  if (url) loadRepoConnectAccounts();
}

/** Who may work on it, to pick: the owner's digital workers, then their own peers on other
 * machines (#2191), which clone it there with the same account signed in. */
function repoConnectWorkers() {
  const workers = typeof workerState === "undefined" ? [] : workerState.list ?? [];
  const trusted = typeof state === "undefined" ? [] : state.trusted ?? [];
  const names = new Set(workers.map((w) => w.name));
  const peers = trusted.filter((t) => t.own_peer && !t.other_person && !names.has(t.name));
  return [...workers.map((w) => ({ name: w.name, peer: false })), ...peers.map((t) => ({ name: t.name, peer: true }))];
}

/** The id of the input for field `name` of account choice `kind`. */
function repoConnectFieldId(kind, name) {
  return `repo-connect-${kind}-${name}`;
}

/** One account to pick: its radio, its hint below it, and the fields it takes. */
function repoConnectChoice(kind, label, hint, fields) {
  const radio = el("input", { type: "radio", name: "repo-connect-choice", value: kind });
  const inputs = fields.map((f) => {
    const id = repoConnectFieldId(kind, f.name);
    const input = f.options?.length
      ? el("select", { id }, ...f.options.map((o) => el("option", { value: o }, o)))
      : el("input", {
        id, type: f.secret ? "password" : "text", spellcheck: "false",
        autocomplete: f.secret ? "new-password" : "off", class: f.secret ? "mono" : null,
      });
    return el("label", { class: "field" }, el("span", { text: f.label }), input);
  });
  return el("div", { class: "repo-connect-choice", "data-choice": kind },
    el("label", { class: "check" }, radio, el("span", { text: label })),
    hint ? el("span", { class: "muted small", text: hint }) : null,
    inputs.length ? el("div", { class: "repo-connect-fields", hidden: true }, ...inputs) : null);
}

/** Shows the accounts `offered` for the URL: the one the repository keeps first, picked. */
function renderRepoConnectChoices(offered) {
  const items = [];
  if (offered.kept) {
    items.push(repoConnectChoice("keep", `Keep the account it uses: ${offered.kept.label}`,
      "It must reach the repository again before each stage.", []));
  }
  for (const c of offered.choices) items.push(repoConnectChoice(c.kind, c.label, c.hint, c.fields));
  $("#repo-connect-choices").replaceChildren(...items);
  const first = $("#repo-connect-choices").querySelector("input[name=repo-connect-choice]");
  if (first) first.checked = true;
  syncRepoConnectChoice();
}

/** Shows the fields of the picked account only. */
function syncRepoConnectChoice() {
  const picked = $("#repo-connect-choices").querySelector("input[name=repo-connect-choice]:checked")?.value;
  for (const choice of $("#repo-connect-choices").querySelectorAll(".repo-connect-choice")) {
    const fields = choice.querySelector(".repo-connect-fields");
    if (fields) fields.hidden = choice.dataset.choice !== picked;
  }
}

/** Asks the agent which accounts it offers for the URL in the box; the answer, or null with
 * why inline (a host it doesn't take, or a URL that names no repository). */
async function loadRepoConnectAccounts() {
  const url = $("#repo-connect-url").value.trim();
  const seq = ++repoConnect.seq;
  repoConnect.offered = null;
  repoConnect.offeredUrl = "";
  $("#repo-connect-error").textContent = "";
  $("#repo-connect-choices").replaceChildren();
  if (!url) return null;
  $("#repo-connect-choices").append(el("span", { class: "muted small", text: "Finding the accounts its host takes…" }));
  try {
    const offered = await api("/api/repo-connect/accounts", { method: "POST", body: JSON.stringify({ url }) });
    if (seq !== repoConnect.seq) return null;
    repoConnect.offered = offered;
    repoConnect.offeredUrl = url;
    renderRepoConnectChoices(offered);
    const login = repoConnect.suggested?.url === url ? repoConnect.suggested.login : null;
    if (login && !offered.kept) {
      const field = $(`#${repoConnectFieldId("gh-auth", "user")}`);
      if (field && [...field.querySelectorAll("option")].some((o) => o.value === login)) field.value = login;
    }
    return offered;
  } catch (err) {
    if (seq !== repoConnect.seq) return null;
    $("#repo-connect-choices").replaceChildren();
    $("#repo-connect-error").textContent = err.message;
    return null;
  }
}

/** The account picked: { keep }, or the account and its secrets beside it, or why not. */
function repoConnectPicked() {
  const picked = $("#repo-connect-choices").querySelector("input[name=repo-connect-choice]:checked")?.value;
  if (!picked) return { error: "Pick the account it uses." };
  if (picked === "keep") return { keep: true };
  const choice = repoConnect.offered.choices.find((c) => c.kind === picked);
  const account = { kind: choice.kind };
  const secrets = {};
  for (const f of choice.fields) {
    const input = $(`#${repoConnectFieldId(choice.kind, f.name)}`);
    const value = input.value.trim();
    if (!value) return { error: `Fill in ${f.label}.`, input };
    if (f.secret) secrets[f.name] = value;
    else account[f.name] = value;
  }
  return { account, secrets };
}

/** The repository and who works on it, as the form says. */
function repoConnectRequest() {
  return {
    url: $("#repo-connect-url").value.trim(),
    workers: [...document.querySelectorAll("#repo-connect-workers input:checked")].map((i) => i.value),
    squad: $("#repo-connect-squad").value || null,
    folder: $("#repo-connect-folder").value.trim() || null,
  };
}

/** Connects the repository to the account picked (unless it keeps its own), then starts the
 * stages. Nothing else changes before a stage's OK. */
async function submitRepoConnect(e) {
  e.preventDefault();
  if (repoConnect.busy) return;
  const error = $("#repo-connect-error");
  error.textContent = "";
  const request = repoConnectRequest();
  if (!request.url) {
    error.textContent = "Give the repository's URL.";
    $("#repo-connect-url").focus();
    return;
  }
  if (!request.workers.length && !request.squad) {
    error.textContent = "Pick the workers that work on it, or a squad.";
    return;
  }
  const button = $("#repo-connect-submit");
  repoConnect.busy = true;
  // Busy, aria-disabled (#2670): it keeps its focus, and repoConnect.busy ignores another press.
  button.setAttribute("aria-disabled", "true");
  button.textContent = "Checking…";
  try {
    // The owner picks from the accounts offered for this URL: not one they haven't seen yet.
    if (repoConnect.offeredUrl !== request.url) {
      if (await loadRepoConnectAccounts()) error.textContent = "Pick the account it uses, then connect.";
      return;
    }
    const offered = repoConnect.offered;
    const picked = repoConnectPicked();
    if (picked.error) {
      error.textContent = picked.error;
      picked.input?.focus();
      return;
    }
    if (!picked.keep) {
      button.textContent = "Connecting…";
      await api("/api/repo-connect/account", {
        method: "POST",
        body: JSON.stringify({ url: request.url, account: picked.account, ...picked.secrets }),
      });
    }
    repoConnect.busy = false;
    await startRepoConnectStages(request, offered);
  } catch (err) {
    // What was typed stays; the server says what is wrong.
    error.textContent = err.message;
  } finally {
    repoConnect.busy = false;
    button.removeAttribute("aria-disabled");
    button.textContent = "Connect and review…";
  }
}

/** The stages' view, on the first stage. */
async function startRepoConnectStages(request, offered) {
  repoConnect.request = request;
  repoConnect.stages = offered.stages.map((s) => ({ ...s, state: "waiting", lines: [], link: null }));
  repoConnect.at = 0;
  repoConnect.finished = false;
  repoConnect.folder = null;
  repoConnect.fit = "waiting";
  $("#repo-connect-form").hidden = true;
  $("#repo-connect-run").hidden = false;
  $("#repo-connect-run-h").textContent = `Connect ${offered.repo.host}/${offered.repo.slug}`;
  $("#repo-connect-run-h").focus();
  await findRepoConnectStage();
}

function repoConnectStage() {
  return repoConnect.stages[repoConnect.at];
}

/** Asks the shown stage what it finds; it changes nothing. */
async function findRepoConnectStage() {
  const stage = repoConnectStage();
  const seq = ++repoConnect.seq;
  repoConnect.found = null;
  repoConnect.rows = [];
  stage.state = "finding";
  $("#repo-connect-stage-h").textContent = stage.title;
  $("#repo-connect-progress").textContent = REPO_CONNECT_FINDING[stage.id] ?? "Looking…";
  $("#repo-connect-lines").replaceChildren();
  $("#repo-connect-detail").replaceChildren();
  $("#repo-connect-ask").textContent = "";
  $("#repo-connect-stage-error").textContent = "";
  renderRepoConnectSteps();
  syncRepoConnectButtons();
  try {
    const { found } = await api(`/api/repo-connect/${stage.id}`, { method: "POST", body: JSON.stringify(repoConnect.request) });
    if (seq !== repoConnect.seq) return;
    repoConnect.found = found;
    if (found.detail?.kind === "clone") repoConnect.folder = found.detail.workers?.[0]?.folder ?? null;
    stage.state = found.ask ? "asks" : "nothing";
    renderRepoConnectFound(found);
  } catch (err) {
    if (seq !== repoConnect.seq) return;
    stage.state = "failed";
    $("#repo-connect-stage-error").textContent = err.message;
  } finally {
    if (seq === repoConnect.seq) {
      $("#repo-connect-progress").textContent = "";
      renderRepoConnectSteps();
      syncRepoConnectButtons();
    }
  }
}

/** What a stage found: its lines, what its owner can edit before the OK, and its question. */
function renderRepoConnectFound(found) {
  const detail = found.detail ?? {};
  const proposals = detail.kind === "checks" ? detail.proposals ?? [] : [];
  // The checks proposed show as rows to keep, edit or drop, not again as lines.
  const asRows = new Set(proposals.map((p) => `${p.name}: ${p.command} (from ${p.source})`));
  // Why the starter pipeline isn't offered shows in its note, not again as a line.
  const starter = detail.kind === "ci" ? detail.starter ?? null : null;
  const notOffered = starter && !starter.may && starter.why_not ? `starter pipeline: ${starter.why_not}` : null;
  // Its git hook setups show in their own line, not again as lines.
  const hooks = detail.kind === "checks" ? detail.hooks ?? null : null;
  const shown = (l) => !asRows.has(l) && !(notOffered && l.endsWith(notOffered)) && !(hooks && repoConnectHooksSaid(hooks, l));
  $("#repo-connect-lines").replaceChildren(...found.lines.filter(shown).map((l) => el("li", { text: l })));
  const parts = [];
  if (detail.kind === "checks") {
    const existing = Object.entries(detail.existing ?? {});
    if (existing.length) {
      parts.push(el("p", { class: "muted small", text: `It has: ${existing.map(([n, c]) => `${n} (${c})`).join(", ")}.` }));
    }
    if (hooks) parts.push(repoConnectHooks(hooks));
    repoConnect.rows = proposals.map((p) => checksDetectRow(p, `From ${p.source}`));
    if (repoConnect.rows.length) parts.push(el("ul", { class: "checks-detect-rows" }, ...repoConnect.rows.map((r) => r.li)));
    if (detail.findings) {
      parts.push(el("details", {}, el("summary", { text: "What the task found" }),
        el("pre", { class: "mono small repo-connect-findings", text: detail.findings })));
    }
  } else if (detail.kind === "skill" && found.ask) {
    parts.push(repoConnectText("Skill", detail.draft?.text ?? "",
      "Markdown. Each model task in the folder gets it in front of its task: edit it before you save it."));
  } else if (detail.kind === "plan" && detail.text && found.ask) {
    parts.push(repoConnectText("Plan", detail.text,
      `Saved as your playbook ${detail.playbook}, to start from Plan mode. Edit it before you save it.`));
  } else if (starter) {
    parts.push(repoConnectStarter(starter));
  }
  $("#repo-connect-detail").replaceChildren(...parts);
  $("#repo-connect-ask").textContent = found.ask ?? "";
  (repoConnect.rows[0]?.keep ?? $("#repo-connect-text") ?? $("#repo-connect-ok")).focus();
}

/** The checks stage's line for the repository's git hook setups (`detail.hooks`, #2523): those
 * it has, that it has none, or why they couldn't be read, which isn't none. */
function repoConnectHooks(hooks) {
  if (hooks.error) return el("p", { class: "small", id: "repo-connect-hooks", text: `Git hooks: couldn't be read: ${hooks.error}` });
  const setups = hooks.setups ?? [];
  const text = setups.length
    ? `Git hooks: ${setups.map((s) => s.text).join("; ")}.`
    : "Git hooks: none. It has no pre-commit, husky or lefthook config, and no core.hooksPath folder.";
  return el("p", { class: "muted small", id: "repo-connect-hooks", text });
}

/** Whether the stage's line `line` only says what the hooks line does: a setup whose tool this
 * machine has, none, or not read. A setup whose tool it lacks keeps its line, which says how to
 * install it. */
function repoConnectHooksSaid(hooks, line) {
  if (!line.startsWith("Git hooks: ")) return false;
  if (hooks.error) return line.startsWith("Git hooks: not read: ");
  const setups = hooks.setups ?? [];
  if (!setups.length) return line.startsWith("Git hooks: none");
  return setups.some((s) => s.has_tool && line.startsWith(`Git hooks: ${s.text}; `));
}

/** The starter pipeline the CI stage offers on Azure Repos (#1894). When the repository's
 * account may add it: its YAML to read before the OK adds it (Skip adds nothing). When it may
 * not: why, and that nothing is offered. */
function repoConnectStarter(starter) {
  if (!starter.may) {
    return el("p", {
      class: "note", id: "repo-connect-starter",
      text: `Proofkin offers no starter pipeline: ${starter.why_not ?? "the repository's account may not add it"}. Nothing is added.`,
    });
  }
  const hint = starter.committed
    ? `${starter.path} is on the ${starter.branch} branch already: it isn't committed again.`
    : `Committed as it is to the ${starter.branch} branch: change it there later like any file. Skip adds nothing.`;
  return el("div", { id: "repo-connect-starter" },
    el("details", {}, el("summary", { text: `The starter pipeline's YAML (${starter.path})` }),
      el("pre", { class: "mono small repo-connect-findings", text: starter.yaml })),
    el("p", { class: "muted small", text: hint }));
}

/** A box for the text a stage saves (the skill, the plan), with its label above and hint below. */
function repoConnectText(label, text, hint) {
  const box = el("textarea", {
    id: "repo-connect-text", class: "mono", rows: "12", spellcheck: "false", "aria-describedby": "repo-connect-text-hint",
  });
  box.value = text;
  return el("label", { class: "field" }, el("span", { text: label }), box,
    el("span", { class: "muted small", id: "repo-connect-text-hint", text: hint }));
}

/** What the OK sends with the shown stage: the checks kept, as edited, or the text; the starter
 * pipeline as it was shown (its YAML, and whether it was on the branch already: the agent adds
 * it only as it was read); or why it can't be sent. */
function repoConnectAnswer(id) {
  if (id === "checks") {
    const checks = {};
    for (const row of repoConnect.rows.filter((r) => r.keep.checked)) {
      const name = row.name.value.trim();
      if (Object.hasOwn(checks, name)) return { error: `Two kept checks are named ${name}: rename one.` };
      checks[name] = row.command.value.trim();
    }
    if (!Object.keys(checks).length) return { error: "Keep at least one check, or skip this stage." };
    return { checks };
  }
  const box = $("#repo-connect-text");
  if ((id === "skill" || id === "plan") && box) {
    const text = box.value.trim();
    if (!text) return { error: `Write the ${id}, or skip this stage.` };
    return { text };
  }
  const starter = repoConnect.found?.detail?.starter;
  if (id === "ci" && starter?.may) return { text: starter.yaml, committed: starter.committed };
  return {};
}

/** The OK: makes the stage's change and goes on; or goes on when there is nothing to change, or
 * looks again after a failure. Once all are through, it closes the dialog. */
async function okRepoConnectStage() {
  if (repoConnect.busy) return;
  if (repoConnect.finished) {
    $("#repo-connect-dialog").close();
    return;
  }
  const stage = repoConnectStage();
  if (stage.state === "failed") return findRepoConnectStage();
  if (stage.state === "nothing") return nextRepoConnectStage();
  if (stage.state !== "asks") return;
  const error = $("#repo-connect-stage-error");
  const answer = repoConnectAnswer(stage.id);
  error.textContent = answer.error ?? "";
  if (answer.error) return;
  const seq = repoConnect.seq;
  repoConnect.busy = true;
  syncRepoConnectButtons();
  let done;
  try {
    ({ done } = await api(`/api/repo-connect/${stage.id}`, {
      method: "POST",
      body: JSON.stringify({ ...repoConnect.request, confirm: true, ...answer }),
    }));
  } catch (err) {
    // What was kept or typed stays; the server says what is wrong.
    if (seq === repoConnect.seq) error.textContent = err.message;
    return;
  } finally {
    repoConnect.busy = false;
    if (seq === repoConnect.seq) syncRepoConnectButtons();
  }
  if (seq !== repoConnect.seq) return;
  stage.state = "done";
  stage.lines = done.lines ?? [];
  // The starter pipeline's URL isn't in its line: the step links to it.
  const href = /^https?:\/\//i.test(done.url ?? "") && !stage.lines.some((l) => l.includes(done.url)) ? done.url : null;
  stage.link = href ? { href, text: stage.id === "ci" ? "Open the pipeline" : "Open it" } : null;
  await nextRepoConnectStage();
}

/** Skip: the stage changes nothing, and the flow goes on. */
async function skipRepoConnectStage() {
  if (repoConnect.busy || repoConnect.finished) return;
  repoConnectStage().state = "skipped";
  await nextRepoConnectStage();
}

async function nextRepoConnectStage() {
  repoConnect.at += 1;
  if (repoConnect.at < repoConnect.stages.length) return findRepoConnectStage();
  await finishRepoConnect();
}

/** All stages are through: what changed, and what didn't; then the last stage, how well
 * Proofkin fits the repository. It only reads: when it can't be loaded it says so, and Connect
 * is done all the same. */
async function finishRepoConnect() {
  const seq = ++repoConnect.seq;
  repoConnect.finished = true;
  repoConnect.found = null;
  repoConnect.rows = [];
  repoConnect.fit = "finding";
  const changed = repoConnect.stages.filter((s) => s.state === "done").length;
  $("#repo-connect-stage-h").textContent = "Connected";
  $("#repo-connect-progress").textContent = "Reading how well Proofkin fits it…";
  $("#repo-connect-lines").replaceChildren(el("li", {
    text: changed ? `${changed} of ${repoConnect.stages.length} stages made their change.` : "Nothing was changed.",
  }));
  $("#repo-connect-detail").replaceChildren();
  $("#repo-connect-ask").textContent = "";
  $("#repo-connect-stage-error").textContent = "";
  renderRepoConnectSteps();
  syncRepoConnectButtons();
  $("#repo-connect-ok").focus();
  const name = repoConnect.folder ?? repoConnect.request?.folder ?? repoConnect.request?.url ?? "";
  try {
    const report = await api(`/api/repos/${encodeURIComponent(name)}/fit`);
    if (seq !== repoConnect.seq) return;
    repoConnect.fit = "shown";
    $("#repo-connect-detail").replaceChildren(repoFitReport(report));
  } catch (err) {
    if (seq !== repoConnect.seq) return;
    repoConnect.fit = "unread";
    $("#repo-connect-stage-error").textContent =
      `${REPO_FIT_TITLE} couldn't be loaded: ${err.message}. The repository is connected all the same.`;
  } finally {
    if (seq === repoConnect.seq) {
      $("#repo-connect-progress").textContent = "";
      renderRepoConnectSteps();
    }
  }
}

/** The fit report: a row each for Host, Tracker, CI, Merge rules and Workers, each with its
 * status in words, why, and its fix with a link to the setting or the doc. */
function repoFitReport(report) {
  return el("section", { class: "repo-fit", "aria-labelledby": "repo-fit-h" },
    el("h4", { id: "repo-fit-h", text: `${REPO_FIT_TITLE}: ${report.repo}` }),
    el("ul", { class: "repo-fit-rows" }, ...report.rows.map((row) => el("li", {
      class: "repo-fit-row", "data-area": row.area,
    },
    el("span", { class: "repo-fit-title", text: row.title }),
    el("span", {
      class: `badge ${REPO_FIT_BADGES[row.status] ?? "neutral"}`, "data-status": row.status, text: row.status_label,
    }),
    el("span", { class: "repo-fit-why", text: row.why }),
    row.fix ? repoFitFix(row.fix, row.title) : null))));
}

/** A row's fix: what to do, and its link when it has one, to Proofkin's docs or to the
 * repository's setting. */
function repoFitFix(fix, title) {
  const href = /^https?:\/\//i.test(fix.link ?? "") ? fix.link : null;
  const text = href?.startsWith("https://github.com/mcbelton/proofkin") ? "Read how" : "Open the setting";
  const link = href ? externalLink(href, text, `${text} for ${title}`) : null;
  return el("span", { class: "repo-fit-fix small" }, `Fix: ${fix.text}`, link ? " " : null, link);
}

/** The list of stages, each with its state and, once done, what it changed; then the last
 * stage, the fit report, shown once the others are through. */
function renderRepoConnectSteps() {
  const steps = repoConnect.stages.map((s, i) => el("li", {
    class: `repo-connect-step ${s.state}`,
    "data-stage": s.id,
    "aria-current": i === repoConnect.at && !repoConnect.finished ? "step" : null,
  },
  el("span", { class: "repo-connect-step-title", text: s.title }),
  el("span", { class: "muted small", text: REPO_CONNECT_STATES[s.state] ?? s.state }),
  s.lines.length ? el("ul", { class: "muted small" }, ...s.lines.map((l) => el("li", { text: l }))) : null,
  s.link ? el("span", { class: "small repo-connect-step-link" }, externalLink(s.link.href, s.link.text, `${s.link.text}: ${s.title}`)) : null));
  if (repoConnect.stages.length) {
    steps.push(el("li", {
      class: `repo-connect-step ${repoConnect.fit}`,
      "data-stage": "fit",
      "aria-current": repoConnect.finished ? "step" : null,
    },
    el("span", { class: "repo-connect-step-title", text: REPO_FIT_TITLE }),
    el("span", { class: "muted small", text: REPO_CONNECT_STATES[repoConnect.fit] ?? repoConnect.fit })));
  }
  $("#repo-connect-steps").replaceChildren(...steps);
}

/** The buttons say what they do for the shown stage, and are disabled while it is busy. */
function syncRepoConnectButtons() {
  const ok = $("#repo-connect-ok");
  const skip = $("#repo-connect-skip");
  $("#repo-connect-close").hidden = repoConnect.finished;
  if (repoConnect.finished) {
    ok.textContent = "Close";
    ok.disabled = false;
    skip.hidden = true;
    return;
  }
  const stage = repoConnectStage();
  if (!stage) return;
  const last = repoConnect.at === repoConnect.stages.length - 1;
  const [label, busy] = stage.id === "ci" && repoConnect.found?.detail?.starter?.may
    ? REPO_CONNECT_STARTER_OK
    : REPO_CONNECT_OK[stage.id] ?? ["OK", "Saving…"];
  ok.textContent = {
    asks: repoConnect.busy ? busy : label,
    nothing: last ? "Finish" : "Next",
    failed: "Try again",
    finding: "Looking…",
  }[stage.state] ?? "OK";
  ok.disabled = repoConnect.busy || stage.state === "finding";
  skip.hidden = stage.state === "nothing";
  skip.disabled = repoConnect.busy || stage.state === "finding";
}

/** What the model says it is doing while a stage looks (`repo-connect` events). */
function onRepoConnectProgress(msg) {
  const stage = repoConnectStage();
  if (!$("#repo-connect-dialog").open || stage?.id !== msg.stage || stage.state !== "finding") return;
  $("#repo-connect-progress").textContent = `${msg.progress}…`;
}

function initRepoConnect() {
  whenSettingsReady(() => $("#connect-repo-btn").addEventListener("click", openRepoConnect));
  onDialogReady("#repo-connect-dialog", () => {
    $("#repo-connect-form").addEventListener("submit", submitRepoConnect);
    $("#repo-connect-url").addEventListener("change", () => loadRepoConnectAccounts());
    $("#repo-connect-choices").addEventListener("change", syncRepoConnectChoice);
    $("#repo-connect-cancel").addEventListener("click", () => $("#repo-connect-dialog").close());
    $("#repo-connect-close").addEventListener("click", () => $("#repo-connect-dialog").close());
    $("#repo-connect-skip").addEventListener("click", skipRepoConnectStage);
    $("#repo-connect-ok").addEventListener("click", okRepoConnectStage);
    $("#repo-connect-dialog").addEventListener("close", () => {
      // An answer that comes after it closed is dropped.
      repoConnect.seq += 1;
      repoConnect.busy = false;
      const back = repoConnect.opener;
      repoConnect.opener = null;
      if (back?.isConnected) {
        if (!back.hidden) back.focus({ preventScroll: true });
      } else if (back && typeof startPage !== "undefined" && startPage.open) {
        // Get started drew its steps again meanwhile, without the button that opened this.
        startFocusNext();
      }
    });
  });
}
