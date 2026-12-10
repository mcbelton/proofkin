// ---------- squads ----------
function renderSquads() {
  const list = $("#squad-list");
  list.replaceChildren();
  const squads = state.squads ?? [];
  for (const s of squads) {
    const online = s.members.filter((m) => m.online).length;
    // What each online member takes (it says in its hello); offline ones say when they connect.
    const takes = s.members.map((m) => {
      const peer = m.online ? state.peers.find((p) => p.name === m.name) : null;
      return peer ? { peer, about: squadMember(peer, providerLabel) } : null;
    });
    const none = online > 0 && takes.every((t) => !t?.about.takes);
    // A squad of your own named any, saved before #any was built in, hides it: it can only go.
    const hides = !s.built_in && s.name === "any";
    list.append(el("li", { class: "squad" },
      avatar({ key: `squad:${s.name}`, kind: "squad" }),
      el("div", { class: "who" },
        el("span", { class: "name", text: `#${s.name}` }),
        el("span", { class: "sub", text: squadOnline(s) }),
        none ? el("span", { class: "warn-text small", text: "No online member can take its steps now." }) : null,
        hides ? el("span", { class: "warn-text small", text: "Saved before #any was built in: it hides the built-in #any (every peer on your allowlist). Remove it to use that one." }) : null),
      // #any is built in and follows your allowlist: there is nothing to change or remove.
      s.built_in
        ? el("div", { class: "row-actions" }, el("span", { class: "muted small", text: "Built in" }))
        : el("div", { class: "row-actions" },
          hides ? null : el("button", {
            type: "button", class: "btn small", "aria-label": `Change squad ${s.name}`,
            onclick: (e) => openSquadDialog(s, e.currentTarget),
          }, "Change…"),
          el("button", {
            type: "button", class: "icon-btn", title: `Remove squad ${s.name}`, "aria-label": `Remove squad ${s.name}`,
            onclick: () => removeSquad(s.name),
          }, icon(ICONS.trash))),
      // Its members, under it the card's full width.
      el("ul", { class: "squad-members" }, ...s.members.map((m, i) => {
        const known = takes[i];
        const activity = m.online || m.paused ? peerState(known?.peer ?? m, state.tasks) : null;
        const runs = known?.about.takes
          ? ` · ${known.peer.capabilities.map(providerLabel).join(", ") || "team steps"}` : "";
        // Members are named as on your allowlist, where each name is one peer.
        const id = state.trusted?.find((t) => t.name === m.name)?.id;
        return el("li", {},
          avatar({ id, key: id ?? m.name }, m.online, "small"),
          peerNameNode(m.name),
          el("span", { class: "muted small", title: activity?.title,
            text: `${m.online ? "" : " · offline"}${activity ? ` · ${activity.squad}${runs}` : ""}`,
          }),
          known && !known.about.takes ? el("span", { class: "warn-text small", text: ` · takes no steps: ${known.about.why}` }) : null,
          // How long its checks typically take, by folder, as your evidence runs say: steps with checks go to the member that finishes them.
          m.checks ? el("span", { class: "squad-times muted small", text: `Typical check times ${m.checks}` }) : null);
      }))));
  }
  if (!squads.some((s) => !s.built_in)) {
    list.append(el("li", { class: "empty" }, "Group peers into squads of your own, then give a squad steps in a ",
      el("strong", { text: "Plan" }), "."));
  }
}

/** The steps of a team plan: its lines that are neither blank, comments nor claims, nor the continuation of a step's text. */
function teamStepCount(plan) {
  return planText.lineKinds(plan).filter(({ kind }) => kind === "step").length;
}

let taskLimitFolder = null;

function focusShareTasks(name) {
  [...$("#facts-shares").querySelectorAll("button[aria-label]")]
    .find((b) => b.getAttribute("aria-label") === `Editing task limit for ${name}`)?.focus();
}

function openShareTasks(share) {
  if ($("#share-tasks-save").disabled) return;
  taskLimitFolder = share.name;
  $("#share-tasks-h").textContent = `Editing task limit for ${share.name}`;
  $("#share-tasks").value = share.task_limit ?? "any";
  $("#share-tasks-error").textContent = "";
  $("#share-tasks-dialog").showModal();
  $("#share-tasks").select();
}

async function submitShareTasks(e) {
  e.preventDefault();
  const save = $("#share-tasks-save");
  if (save.disabled) return;
  const name = taskLimitFolder;
  $("#share-tasks-error").textContent = "";
  save.disabled = true;
  save.textContent = "Saving…";
  try {
    const body = JSON.stringify({ tasks: $("#share-tasks").value });
    const { task_limit } = await api(`/api/shares/${encodeURIComponent(name)}/tasks`, { method: "PUT", body });
    const share = state.me.shares.find((s) => s.name === name);
    if (share) share.task_limit = task_limit;
    $("#share-tasks-dialog").close();
    renderMe();
    focusShareTasks(name);
  } catch (err) {
    $("#share-tasks-error").textContent = err.message;
  } finally {
    save.disabled = false;
    save.textContent = "Save task limit";
  }
}

/** The Checks dialog of a shared folder (#1152): its checks and those its files propose, each
 * to keep, edit or drop. Try checks runs the kept ones once on the default branch, here or on a
 * worker, and a check that fails there is unticked: it is left out unless its owner ticks it
 * again. `open` counts its openings, so an answer for an earlier one is dropped. */
const checksDetect = { folder: null, opener: null, rows: [], open: 0 };

/** A row of the Checks dialog: whether the check is kept, its name and command (both
 * editable), where it came from, and how its last try went. */
function checksDetectRow(check, source) {
  const keep = el("input", { type: "checkbox", "aria-label": `Keep check ${check.name}` });
  keep.checked = true;
  const name = el("input", {
    type: "text", class: "mono", value: check.name, maxlength: "64", spellcheck: "false",
    "aria-label": `Name of check ${check.name}`,
  });
  const command = el("input", {
    type: "text", class: "mono", value: check.command, spellcheck: "false",
    "aria-label": `Command of check ${check.name}`,
  });
  const result = el("div", { class: "checks-detect-result small", hidden: true });
  const li = el("li", { class: "checks-detect-row" },
    el("div", { class: "checks-detect-line" }, keep, name, command),
    el("div", { class: "muted small", text: source }),
    result);
  return { keep, name, command, result, li };
}

/** Disables Try checks and Save checks while the dialog loads or one of them runs. */
function checksDetectBusy(busy) {
  $("#checks-detect-try").disabled = busy;
  $("#checks-detect-save").disabled = busy;
}

/** Opens the Checks dialog of shared folder `folder`; with `onlyIfProposed` (after Link repo),
 * only if its files propose checks it doesn't have. Answers whether the dialog is shown. */
async function openChecksDetect(folder, opener, onlyIfProposed = false) {
  const dialog = $("#checks-detect-dialog");
  const open = ++checksDetect.open;
  checksDetect.folder = folder;
  checksDetect.opener = opener ?? null;
  checksDetect.rows = [];
  $("#checks-detect-h").textContent = `Checks of ${folder}`;
  $("#checks-detect-rows").replaceChildren();
  $("#checks-detect-worker").replaceChildren();
  $("#checks-detect-error").textContent = "";
  $("#checks-detect-status").textContent = "Reading the folder's files…";
  $("#checks-detect-try").textContent = "Try checks";
  $("#checks-detect-save").textContent = "Save checks";
  checksDetectBusy(true);
  if (!onlyIfProposed && !dialog.open) dialog.showModal();
  try {
    const res = await api(`/api/shares/${encodeURIComponent(folder)}/checks/proposed`);
    if (open !== checksDetect.open) return dialog.open;
    if (onlyIfProposed && !res.proposals.length) return false;
    const count = res.proposals.length;
    checksDetect.rows = [
      ...Object.entries(res.checks ?? {}).map(([name, command]) =>
        checksDetectRow({ name, command }, "A check of this folder")),
      ...res.proposals.map((p) => checksDetectRow(p, `From ${p.source}`)),
    ];
    $("#checks-detect-rows").replaceChildren(...checksDetect.rows.map((r) => r.li));
    $("#checks-detect-worker").replaceChildren(...res.workers.map((w) => el("option", {
      value: w.id,
      text: w.here ? `This agent (${w.name})`
        : `${w.name}: runs its own ${w.checks?.length ? w.checks.join(", ") : "checks, and has none here"}`,
    })));
    $("#checks-detect-status").textContent = count
      ? `Its files propose ${count === 1 ? "1 check" : `${count} checks`} it doesn't have yet.`
      : "Its files propose no checks it doesn't have.";
    if (!dialog.open) dialog.showModal();
    checksDetect.rows[0]?.keep.focus();
    return true;
  } catch (err) {
    if (open !== checksDetect.open) return dialog.open;
    if (!dialog.open) dialog.showModal();
    $("#checks-detect-status").textContent = "";
    $("#checks-detect-error").textContent = err.message;
    return true;
  } finally {
    if (open === checksDetect.open) checksDetectBusy(false);
  }
}

/** The kept checks of the Checks dialog, by name, as edited; or why they can't be sent. */
function checksDetectPicked() {
  const checks = {};
  const names = new Set();
  for (const row of checksDetect.rows.filter((r) => r.keep.checked)) {
    const name = row.name.value.trim();
    if (names.has(name)) return { error: `Two kept checks are named ${name}: rename one.` };
    names.add(name);
    checks[name] = row.command.value.trim();
  }
  return { checks };
}

/** Focus back on what opened the Checks dialog of `folder`: its opener, else (the list was
 * drawn again) the folder's Checks… button. */
function focusChecksDetect(folder) {
  const opener = checksDetect.opener;
  const back = opener?.isConnected ? opener
    : [...document.querySelectorAll("#facts-shares button[aria-label]")]
      .find((b) => b.getAttribute("aria-label") === `Checks of ${folder}`);
  back?.focus();
}

/** Each tried check's result on its row: Passed, or Failed with how it ended and the end of
 * its output, unticked so that it is left out unless its owner ticks it again. */
function showChecksDetectResults(res) {
  const results = new Map(res.results.map((r) => [r.name, r]));
  for (const row of checksDetect.rows) {
    const name = row.name.value.trim();
    const r = results.get(name);
    const skipped = res.skipped.includes(name);
    row.result.hidden = !r && !skipped;
    if (skipped) {
      row.result.replaceChildren(el("span", { class: "muted", text: `Not tried: ${res.worker} has no check named ${name}.` }));
      continue;
    }
    if (!r) continue;
    const ran = res.here ? "" : ` (${res.worker} ran ${r.command})`;
    if (r.passed) {
      row.result.replaceChildren(el("span", { class: "status done", text: "Passed" }), ` ${r.outcome}${ran}`);
      continue;
    }
    row.keep.checked = false;
    row.result.replaceChildren(
      el("span", { class: "status failed", text: "Failed" }),
      ` on the default branch: ${r.outcome}${ran}. It is left out unless you tick it again.`,
      r.output ? el("details", {}, el("summary", { text: "Output" }),
        el("pre", { class: "mono checks-detect-output", text: r.output })) : null);
  }
  const failed = res.results.filter((r) => !r.passed).length;
  const tried = res.results.length === 1 ? "1 check" : `${res.results.length} checks`;
  $("#checks-detect-status").textContent = `Tried ${tried} ${res.here ? "here" : `on ${res.worker}`}, on ${res.on}: `
    + (failed ? `${failed} failed.` : "all passed.");
}

async function tryChecksDetect() {
  const button = $("#checks-detect-try");
  if (button.disabled) return;
  const { checks, error } = checksDetectPicked();
  $("#checks-detect-error").textContent = error ?? "";
  if (error) return;
  const open = checksDetect.open;
  checksDetectBusy(true);
  button.textContent = "Trying…";
  $("#checks-detect-status").textContent = "Trying the kept checks once on the default branch…";
  try {
    const res = await api(`/api/shares/${encodeURIComponent(checksDetect.folder)}/checks/try`, {
      method: "POST",
      body: JSON.stringify({ checks, worker: $("#checks-detect-worker").value || null }),
    });
    if (open === checksDetect.open) showChecksDetectResults(res);
  } catch (err) {
    if (open !== checksDetect.open) return;
    $("#checks-detect-status").textContent = "";
    showRequestError($("#checks-detect-error"), err);
  } finally {
    if (open === checksDetect.open) {
      checksDetectBusy(false);
      button.textContent = "Try checks";
    }
  }
}

async function saveChecksDetect(e) {
  e.preventDefault();
  const save = $("#checks-detect-save");
  if (save.disabled) return;
  const { checks, error } = checksDetectPicked();
  $("#checks-detect-error").textContent = error ?? "";
  if (error) return;
  const open = checksDetect.open;
  const folder = checksDetect.folder;
  checksDetectBusy(true);
  save.textContent = "Saving…";
  try {
    const res = await api(`/api/shares/${encodeURIComponent(folder)}/checks`, {
      method: "PUT",
      body: JSON.stringify({ checks }),
    });
    const share = state.me?.shares?.find((s) => s.name === folder);
    if (share) share.checks = res.checks;
    if (open === checksDetect.open) $("#checks-detect-dialog").close();
    renderMe();
    focusChecksDetect(folder);
    toast(`Saved the checks of ${folder}`);
  } catch (err) {
    if (open === checksDetect.open) $("#checks-detect-error").textContent = err.message;
  } finally {
    if (open === checksDetect.open) {
      checksDetectBusy(false);
      save.textContent = "Save checks";
    }
  }
}

let teamFolder = null;

function openTeamDialog(share, opener) {
  teamFolder = share.name;
  const me = state.me.name;
  $("#team-h").textContent = `Team plan for ${share.name}`;
  $("#team-intro").textContent = `Peers with edit access hand this folder team steps (name team @${me}:${share.name} what to do). `
    + "This agent's team runs the plan on its own peers, digital workers and squads.";
  const plan = $("#team-plan");
  plan.value = share.team ?? "";
  plan.placeholder = `claim: T-1 {task} passes the tests\nbuild @alice:${share.name} verify=test claims=T-1 {task}`;
  // It opens on what the folder does now: its plan, or its model writing one.
  const byModel = Boolean(share.team_model);
  $("#team-by-owner").checked = !byModel;
  $("#team-by-model").checked = byModel;
  $("#team-approve").checked = Boolean(share.team_approval);
  showTeamBy();
  $("#team-error").textContent = "";
  $("#team-remove").hidden = !share.team && !byModel;
  $("#team-dialog").addEventListener("close", () => {
    if (opener.isConnected) opener.focus();
  }, { once: true });
  $("#team-dialog").showModal();
  (share.team ? plan : $(byModel ? "#team-by-model" : "#team-by-owner")).focus();
}

/** Shows only the fields of who writes the team plan: the plan for "I do", the approval for the model. */
function showTeamBy() {
  const byModel = $("#team-by-model").checked;
  $("#team-plan-field").hidden = byModel;
  $("#team-approve-field").hidden = !byModel;
}

/** What shared folder `s` does with team steps, for its line in the shares list (none: nothing). */
function teamLine(s) {
  if (s.team_model) {
    return s.team_approval ? "Takes team steps (its model writes the plan, you approve each)" : "Takes team steps (its model writes the plan)";
  }
  if (!s.team) return null;
  const n = teamStepCount(s.team);
  return `Takes team steps (${n} ${n === 1 ? "step" : "steps"})`;
}

/** What a linked shared folder `s` without a CI workflow means for its pull requests (#1153). */
function noCiLine(s) {
  if (s.pull_requests && s.merge_without_ci) return "No CI workflow: the boss merges its pull requests on this agent's checks";
  if (s.pull_requests) return "No CI workflow: its pull requests wait for you, unless you add CI or let the boss merge on this agent's checks";
  return "No CI workflow: add one that runs this folder's checks on GitHub";
}

/** Saves how shared folder `name` takes pull request steps (`body`, as PUT
 * /api/shares/{name}/pull-requests takes it), with `inputs` disabled meanwhile; toasts
 * `done`, or the server's error. */
async function savePullRequests(name, body, done, inputs) {
  for (const i of inputs) i.disabled = true;
  try {
    await api(`/api/shares/${encodeURIComponent(name)}/pull-requests`, { method: "PUT", body: JSON.stringify(body) });
    toast(done);
    await loadState();
  } catch (err) {
    toast(err.message, "error");
    await loadState();
  } finally {
    for (const i of inputs) i.disabled = false;
  }
}

/** Whether peers may end a plan with a pull request step in shared folder `s`: this agent
 * then pushes their tasks' branch and opens the pull request with its GitHub account,
 * each one once you approve it if you tick that too, and, in a repository without CI,
 * whether the boss may merge them on the checks this agent ran. */
function pullRequestsToggle(s) {
  const save = (body, done, inputs) => savePullRequests(s.name, body, done, inputs);
  const input = el("input", { type: "checkbox", checked: Boolean(s.pull_requests) });
  const approve = el("input", { type: "checkbox", checked: Boolean(s.pull_request_approval) });
  const withoutCi = el("input", { type: "checkbox", checked: Boolean(s.merge_without_ci) });
  const inputs = [input, approve, withoutCi];
  input.addEventListener("change", () => {
    const on = input.checked;
    save({ on }, on ? `${s.name} takes pull request steps` : `${s.name} no longer takes pull request steps`, inputs);
  });
  approve.addEventListener("change", () => {
    const approval = approve.checked;
    save({ on: true, approval }, approval ? `You approve each pull request in ${s.name} before it is opened`
      : `${s.name} opens pull requests without asking you`, inputs);
  });
  // In a repository without CI, the boss merges on the checks this agent ran (#1153).
  withoutCi.addEventListener("change", () => {
    const on = withoutCi.checked;
    save({ on: true, merge_without_ci: on }, on
      ? `Without CI, the boss merges ${s.name}'s pull requests on this agent's checks`
      : `Without CI, ${s.name}'s pull requests wait for you`, inputs);
  });
  return el("span", { class: "pr-toggles" },
    el("label", {
      class: "check small",
      title: "Peers with edit access may end a plan with a pull request step here: this agent pushes the branch of their tasks' work and opens the pull request with your GitHub account, then follows it until it is merged",
    }, input, el("span", { text: "Takes pull request steps" })),
    s.pull_requests
      ? el("label", {
        class: "check small",
        title: "Each request waits under Approvals until you approve it; the pull request says you did",
      }, approve, el("span", { text: "Ask me to approve each one" }))
      : null,
    s.pull_requests
      ? el("label", {
        class: "check small",
        title: "In a repository with no CI workflow, the boss merges a pull request once this agent ran the folder's checks on it merged with its base and they passed; their signed record goes on the pull request. Off: it waits for you, as without CI",
      }, withoutCi, el("span", { text: "Without CI, let the boss merge on this agent's checks" }))
      : null);
}

/// Runs a team plan request with `button` disabled and saying `busy`; on success closes
/// the dialog and refreshes the card, on an error shows the server's words and keeps the text.
async function sendTeamPlan(button, busy, request, done) {
  const buttons = [...$("#team-form").querySelectorAll("button")];
  const label = button.textContent;
  $("#team-error").textContent = "";
  for (const b of buttons) b.disabled = true;
  button.textContent = busy;
  const folder = teamFolder;
  try {
    await request(`/api/shares/${encodeURIComponent(folder)}/team`);
    $("#team-dialog").close();
    toast(done(folder));
    await loadState();
    // The card was rebuilt: focus the new button of the same folder.
    [...document.querySelectorAll("button[aria-label]")]
      .find((b) => b.getAttribute("aria-label") === `Team plan for ${folder}`)?.focus();
  } catch (err) {
    $("#team-error").textContent = err.message;
  } finally {
    for (const b of buttons) b.disabled = false;
    button.textContent = label;
  }
}

function submitTeamPlan(e) {
  e.preventDefault();
  const byModel = $("#team-by-model").checked;
  const approve = $("#team-approve").checked;
  return sendTeamPlan($("#team-save"), "Saving…",
    (url) => api(url, { method: "PUT", body: JSON.stringify(byModel ? { model: true, approve } : { plan: $("#team-plan").value }) }),
    (folder) => (byModel ? `Your model writes the team plans for ${folder}${approve ? "; you approve each before it runs" : ""}`
      : `Saved the team plan for ${folder}`));
}

async function removeTeamPlan() {
  const folder = teamFolder;
  const ok = await confirmDialog({
    title: `Remove the team plan for ${folder}?`,
    body: "Peers can no longer hand this folder team steps. The folder, its checks and its other settings stay.",
    confirm: "Remove team plan",
    danger: true,
  });
  if (!ok) return;
  await sendTeamPlan($("#team-remove"), "Removing…", (url) => api(url, { method: "DELETE" }),
    (name) => `Removed the team plan for ${name}`);
}

// The squad the dialog changes (null: a new one), and the button that opened it.
let squadEditing = null;
let squadOpener = null;

function openSquadDialog(squad = null, opener = $("#add-squad-btn")) {
  squadEditing = squad;
  squadOpener = opener;
  $("#squad-form").reset();
  $("#squad-error").textContent = "";
  $("#squad-h").textContent = squad ? `Change squad #${squad.name}` : "New squad";
  const name = $("#squad-name");
  name.value = squad?.name ?? "";
  name.readOnly = !!squad;
  const members = new Set((squad?.members ?? []).map((m) => m.name));
  // Each with what it takes: what it runs and where, or why no step can go to it.
  const check = (value, label, about, warn, i, who, online) => el("label", { class: "check squad-check" },
    el("input", {
      type: "checkbox", value, "aria-labelledby": `squad-member-${i}`, "aria-describedby": `squad-member-about-${i}`,
      ...(members.has(value) ? { checked: "" } : {}),
    }),
    el("span", {},
      el("span", { class: "squad-check-name" },
        avatar(who, online, "small"),
        el("span", { id: `squad-member-${i}`, ...peerRealName(value), text: label })),
      el("span", { id: `squad-member-about-${i}`, class: `small ${warn ? "warn-text" : "muted"}`, text: about })));
  // Members that left the allowlist stay listed, so they can be dropped.
  const gone = [...members].filter((m) => !state.trusted.some((t) => t.name === m));
  const box = $("#squad-members");
  box.replaceChildren(...(state.trusted.length || gone.length
    ? [...state.trusted.map((t, i) => {
      const peer = state.peers.find((p) => p.id === t.id);
      const about = peer ? squadMember(peer, providerLabel) : null;
      return check(t.name, peerShown(t.name), about?.text ?? "offline: what it runs shows when it connects", about && !about.takes, i,
        { id: t.id }, !!peer);
    }),
    ...gone.map((m, i) => check(m, m, "not on the allowlist: it takes no steps", true, state.trusted.length + i, { key: m }))]
    : [el("span", { class: "muted small", text: "Add peers to the allowlist first." })]));
  $("#squad-dialog").showModal();
  (squad ? box.querySelector("input") ?? name : name).focus();
}

async function submitSquad(e) {
  e.preventDefault();
  const name = $("#squad-name").value.trim();
  const members = [...document.querySelectorAll("#squad-members input:checked")].map((i) => i.value);
  if (!name || !members.length) {
    $("#squad-error").textContent = "Enter a name and pick at least one member.";
    return;
  }
  // any is built in: the server says so in its own words.
  if (!squadEditing && name !== "any" && (state.squads ?? []).some((s) => s.name === name)) {
    $("#squad-error").textContent = `There is already a squad #${name}: use Change… on it instead.`;
    return;
  }
  // A squad no step can go to: every member is online and takes none (offline ones may).
  const idle = members.map((m) => state.peers.find((p) => p.name === m))
    .filter((p) => p && !squadMember(p).takes);
  if (idle.length === members.length) {
    $("#squad-error").textContent = `No step could go to it: ${idle.map((p) => p.name).join(", ")} `
      + `${idle.length === 1 ? "runs" : "run"} no models in a folder shared with you. Pick a member that does, or leads a team plan.`;
    return;
  }
  try {
    await api("/api/squads", { method: "POST", body: JSON.stringify({ name, members }) });
    $("#squad-dialog").close();
    toast(`Squad #${name} saved`);
  } catch (err) {
    $("#squad-error").textContent = err.message;
  }
}

async function removeSquad(name) {
  const ok = await confirmDialog({
    title: `Remove squad #${name}?`,
    body: "Plans that name it will no longer run. Its members stay on the allowlist.",
    confirm: "Remove squad",
    danger: true,
  });
  if (!ok) return;
  try {
    await api(`/api/squads/${encodeURIComponent(name)}`, { method: "DELETE" });
    toast(`Squad #${name} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

// ---------- projects ----------
// Projects of several repositories (#1158): the project the dialog changes (null: a new
// one), and the button that opened it.
let projectEditing = null;
let projectOpener = null;

/** The Projects card: each project's repositories in the order their changes land, with the
 * folders linked to each, its tracker, and what to do with it. */
function renderProjects() {
  const list = $("#project-list");
  if (!list) return;
  const projects = state.projects ?? [];
  list.replaceChildren(...projects.map((p) => el("li", { class: "project" },
    el("div", { class: "who" },
      el("span", { class: "name", text: p.name }),
      el("span", { class: "sub", text: `Tracked in ${p.tracker} · its pull requests merge in this order:` }),
      el("ol", { class: "project-repos" }, ...p.repos.map((r) => el("li", {},
        el("span", { class: "mono", text: r.repo }),
        r.folders.length
          ? el("span", { class: "muted small", text: ` · ${r.folders.join(", ")}` })
          : el("span", { class: "warn-text small", text: " · no folder linked to it: share one that is, so steps can work in it" }))))),
    el("div", { class: "row-actions" },
      el("button", {
        type: "button", class: "btn small", "aria-label": `Lead on project ${p.name}`,
        onclick: () => developOnProject(p.name),
      }, "Lead"),
      el("button", {
        "data-icon": "documents",
        type: "button", class: "btn small", "aria-label": `Documents of project ${p.name}`,
        onclick: (e) => docsView.open({ project: p.name }, e.currentTarget),
      }, "Documents"),
      el("button", {
        type: "button", class: "btn small", "aria-label": `Change project ${p.name}`,
        onclick: (e) => openProjectDialog(p, e.currentTarget),
      }, "Change…"),
      el("button", {
        type: "button", class: "icon-btn", title: `Remove project ${p.name}`, "aria-label": `Remove project ${p.name}`,
        onclick: () => removeProject(p.name),
      }, icon(ICONS.trash))))));
  if (!projects.length) {
    list.append(el("li", { class: "empty" }, "An app of several repositories? Link them in a project: a lead plans them together, and the pull requests merge in order."));
  }
}

function openProjectDialog(project = null, opener = $("#add-project-btn")) {
  projectEditing = project;
  projectOpener = opener;
  $("#project-form").reset();
  $("#project-error").textContent = "";
  $("#project-h").textContent = project ? `Change project ${project.name}` : "New project";
  const name = $("#project-name");
  name.value = project?.name ?? "";
  name.readOnly = !!project;
  $("#project-repos").value = (project?.repos ?? []).map((r) => r.repo).join("\n");
  $("#project-tracker").value = project?.tracker ?? "";
  $("#project-dialog").showModal();
  (project ? $("#project-repos") : name).focus();
}

async function submitProject(e) {
  e.preventDefault();
  const error = $("#project-error");
  const submit = $("#project-submit");
  const name = $("#project-name").value.trim();
  const repos = $("#project-repos").value.split(/[\s,]+/).map((r) => r.trim()).filter(Boolean);
  const tracker = $("#project-tracker").value.trim();
  error.textContent = "";
  if (!name || repos.length < 2) {
    error.textContent = "Enter a name and at least two repositories, one owner/repo per line.";
    return;
  }
  if (!projectEditing && (state.projects ?? []).some((p) => p.name === name)) {
    error.textContent = `There is already a project ${name}: use Change… on it instead.`;
    return;
  }
  submit.disabled = true;
  submit.textContent = "Saving…";
  try {
    await api("/api/projects", { method: "POST", body: JSON.stringify({ name, repos, ...(tracker ? { tracker } : {}) }) });
    $("#project-dialog").close();
    toast(`Project ${name} saved`);
  } catch (err) {
    error.textContent = err.message;
  } finally {
    submit.disabled = false;
    submit.textContent = "Save project";
  }
}

async function removeProject(name) {
  const ok = await confirmDialog({
    title: `Remove project ${name}?`,
    body: "Plans that name it will no longer check out. Its repositories and their folders stay as they are.",
    confirm: "Remove project",
    danger: true,
  });
  if (!ok) return;
  try {
    await api(`/api/projects/${encodeURIComponent(name)}`, { method: "DELETE" });
    toast(`Project ${name} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

function upsertTask(task) {
  const i = state.tasks.findIndex((t) => t.id === task.id);
  const isNew = i < 0;
  if (isNew) state.tasks.push(task);
  else state.tasks[i] = task;
  renderTasks();
  syncAskTurn(task);
  if (!isNew && !["running", "waiting"].includes(task.status)) {
    const verb = { done: "finished", failed: "failed", cancelled: "cancelled", skipped: "skipped" }[task.status];
    const label = task.step ? `Step ${task.step}` : `Task #${task.id}`;
    toast(`${label} ${verb}`, task.status === "failed" ? "error" : "");
  }
}

async function cancelTask(t, button) {
  button.disabled = true;
  try {
    await api(`/api/tasks/${t.id}`, { method: "DELETE" });
  } catch (err) {
    button.disabled = false;
    toast(err.message, "error");
  }
}

async function retryStep(t, choice) {
  const key = stepRetryKey(t, choice);
  const errorKey = stepRetryErrorKey(t, choice);
  if (stepRetryRequests.has(key)) return;
  stepRetryRequests.add(key);
  stepRetryErrors.delete(errorKey);
  renderTasks();
  try {
    const result = await api(choice.url, { method: "POST", body: JSON.stringify(choice.body) });
    if (choice.kind === "resume") {
      if (result.run && !state.runs.some((r) => r.id === result.run)) {
        state.runs.push({ id: result.run, resumes: t.run, plan: result.plan });
        renderTasks();
      }
      await loadRuns().catch((err) => toast(err.message, "error"));
    } else if (result.message) toast(result.message);
  } catch (err) {
    stepRetryErrors.set(errorKey, err.message);
  } finally {
    stepRetryRequests.delete(key);
    renderTasks();
  }
}

// ---------- approvals ----------
function approvalChanges(id, details) {
  const content = el("div", { class: "review-body" });
  let loaded = false;
  details.addEventListener("toggle", async () => {
    if (!details.open || loaded) return;
    loaded = true;
    content.replaceChildren(el("p", { class: "muted small", role: "status", text: "Reading changes…" }));
    try {
      const { steps } = await api(`/api/approvals/${id}/changes`);
      content.replaceChildren(...steps.map((step) => el("div", { class: "review-part" },
        el("h3", { text: `${step.step} · ${step.peer}` }),
        el("ul", { class: "review-list" }, ...step.files.map((file) => el("li", {},
          el("span", { class: "mono", translate: "no", text: file.path }), " ",
          file.added === null ? el("span", { class: "muted", text: "(line counts unavailable)" })
            : el("span", { class: "diff-counts" },
              el("span", { class: "diff-added", text: `+${file.added}` }), " ",
              el("span", { class: "diff-removed", text: `−${file.removed}` }))))),
        el("div", { class: "task-actions" }, step.verified && step.patch
          ? el("button", {
            type: "button", class: "btn small", "aria-label": `Changes from ${step.step} on ${step.peer}`,
            onclick: (e) => openApprovalPatch(step, e.currentTarget),
          }, "Changes")
          : el("p", { class: "warn-text small", text: step.reason })))));
    } catch (err) {
      content.replaceChildren(el("p", { class: "form-error", role: "alert", text: err.message }));
      loaded = false;
    }
  });
  return content;
}

function openApprovalPatch(step, opener) {
  const files = diffFileNodes(diffSections(step.patch));
  const close = el("button", { "data-icon": "close", type: "button", class: "btn small", onclick: () => dialog.close() }, "Close");
  const dialog = el("dialog", { class: "wide", "aria-labelledby": "approval-patch-h" },
    el("div", { class: "dialog-body" },
      el("div", { class: "card-head" },
        el("h2", { id: "approval-patch-h", text: `Changes from ${step.step} · ${step.peer}` }),
        el("span", { class: "head-actions" }, close)),
      el("div", { class: "review-body" }, files.length ? files
        : el("pre", { class: "diff", tabindex: "0", translate: "no", text: step.patch }))));
  guardDialog(dialog);
  dialog.addEventListener("close", () => {
    dialog.remove();
    if (opener.isConnected) opener.focus();
  });
  document.body.append(dialog);
  dialog.showModal();
  close.focus();
}

function delegationErrorText(reason) {
  return reason ? `The boss left this for you: ${reason}` : "";
}

function renderApprovals() {
  const list = $("#approvals-list");
  const approvals = state.approvals ?? [];
  $("#approvals-panel").hidden = !approvals.length;
  $("#approvals-count").textContent = approvals.length;
  list.replaceChildren(...approvals.map((a) => {
    // A plan step's approval to share your knowledge beyond its scope (#1551) has its own answers.
    if (a.knowledge) return knowledgeApprovalItem(a);
    // A peer's request to approve its pull request (#1128): Approve or Decline, a note optional.
    const pull = Boolean(a.pull_request);
    const note = el("textarea", {
      rows: "2", class: "approval-note", maxlength: "500", "aria-label": `Note for request ${a.id}`,
      placeholder: pull ? "Note (optional, sent with a decline)"
        : a.changes ? "Note (required to ask for changes or reject)" : "Note (required to reject)",
    });
    // Its note is Markdown: Write / Preview shows it as it will look.
    const noteBox = mdPreview.attach(note, { name: `the note for request ${a.id}`, shown: "note" }).box;
    const error = el("p", { class: "form-error", role: "alert" });
    // approve: true, "changes" or false (reject).
    const answer = async (how, button) => {
      if (how !== true && !pull && !note.value.trim()) {
        error.textContent = how === "changes" ? "Say what to change." : "Say why you reject it.";
        note.focus();
        return;
      }
      button.disabled = true;
      try {
        await api(`/api/approvals/${a.id}`, {
          method: "POST",
          body: JSON.stringify({ approved: how === true, changes: how === "changes", note: note.value }),
        });
        toast(pull
          ? how === true ? "Approved: it posts an approving review with its GitHub account" : "Declined: the boss asks someone else"
          : how === true ? "Approved" : how === "changes" ? "Asked for changes: the work is done again, then you're asked again" : "Rejected");
      } catch (err) {
        button.disabled = false;
        // Refused while the agent restarts in a moment (#1800): a notice, the note kept.
        showRequestError(error, err);
      }
    };
    const details = el("details", { open: pull }, el("summary", { text: "What you're approving" }),
      el("div", { class: "result", tabindex: "0" }, renderMarkdown(a.text)));
    if (a.plan_signoff) details.append(approvalChanges(a.id, details));
    return el("li", { class: `task approval${pull ? " pull-approval" : ""}` },
      el("div", { class: "task-top" },
        el("span", { class: "task-title", text: `${a.title} · from ${a.from}` }),
        el("span", { class: "status waiting", text: "Needs you" })),
      pull ? el("p", { class: "task-meta" }, externalLink(a.pull_request, "Pull request", `The pull request ${a.from} asks you to approve`)) : null,
      el("p", {
        id: `approval-review-error-${a.id}`, class: "warn-text small",
        hidden: !a.delegation_error, text: delegationErrorText(a.delegation_error),
      }),
      details,
      a.preview ? el("div", { class: "task-actions" },
        el("button", { type: "button", class: "btn small", onclick: (e) => openPreview({ approval: a.id }, e.currentTarget) }, previewText(a.preview)),
        el("span", {
          class: "task-meta",
          text: a.preview === "review pack"
            ? "Read the decks and design documents, and click through the prototype, before you answer"
            : "Click through the UX prototype before you answer",
        })) : null,
      noteBox,
      error,
      el("div", { class: "approval-actions" },
        el("button", { "data-icon": "approve", type: "button", class: "btn primary small", onclick: (e) => answer(true, e.currentTarget) }, "Approve"),
        a.changes
          ? el("button", {
            type: "button", class: "btn small",
            title: "The work is done again with your note, then you're asked again",
            onclick: (e) => answer("changes", e.currentTarget),
          }, "Ask for changes")
          : null,
        el("button", { "data-icon": "reject", type: "button", class: "btn small danger", onclick: (e) => answer(false, e.currentTarget) }, pull ? "Decline" : "Reject")));
  }));
}

// ---------- evidence runs ----------
let runsRequest = 0;
async function loadRuns() {
  const request = ++runsRequest;
  const res = await api("/api/runs");
  if (request !== runsRequest) return;
  const list = $("#runs-list");
  // Keep active resumptions for their step links, but only list saved evidence runs here.
  const runs = [...res.runs, ...(res.resuming ?? [])];
  // How runs resume each other, and the automatic resumes still to come: the plan cards show them.
  const links = res.run_links ?? [];
  const pending = res.auto_resumes ?? [];
  const changed = JSON.stringify([runs, links, pending])
    !== JSON.stringify([state.runs, state.runLinks ?? [], state.autoResumes ?? []]);
  Object.assign(state, { runs, runLinks: links, autoResumes: pending });
  if (changed) renderTasks();
  $("#runs-count").textContent = res.runs.length;
  list.replaceChildren();
  if (!res.runs.length) {
    list.append(el("li", { class: "empty" }, "No runs yet. Run a ", el("strong", { text: "Plan" }),
      " with claim: lines and verify= checks to collect evidence."));
  }
  for (const r of res.runs.slice(0, 20)) {
    const verdict = r.pull_request_checks_passed ? "PR checks passed"
      : r.claims ? (r.passed ? "Pass" : "Fail") : "No claims";
    const status = r.passed || r.pull_request_checks_passed ? "done" : r.claims ? "failed" : "skipped";
    const links = [];
    if (r.resumes) links.push(" · Resumes run ", resumeRunLink(r.resumes));
    if (r.resumed_by?.length) links.push(" · Resumed by run ", ...r.resumed_by.flatMap((id, i) => [i ? ", " : null, resumeRunLink(id)]));
    list.append(el("li", { class: "run-item", id: `run-${r.id}` },
      el("button", { type: "button", class: "run-open", onclick: () => openRun(r.id), "aria-label": `Open evidence run ${r.id}: ${r.title}`, title: `Evidence run ${r.id}` },
        // What it was about is prose: its id only when it has no title.
        el("span", { class: r.title ? "task-title run-title" : "task-title", text: r.title || r.id }),
        el("span", { class: `status ${status}`, text: verdict })),
      el("div", { class: "task-meta" }, `${r.plan != null ? `Plan ${r.plan} · ` : ""}${stamp(r.started_unix * 1000)} · ${r.proven}/${r.claims} claims proven · ${r.steps_done}/${r.steps} steps done`, ...links)));
  }
}

