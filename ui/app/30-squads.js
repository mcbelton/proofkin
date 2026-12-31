// ---------- squads ----------
/** Settings' squads, a row each (#4448), its members under it while it is open: drawn while the
 * list shows, else once it shows again (#2332). The focus stays on the control it was on. */
function renderSquads() {
  if (deferUntilSettings(renderSquads)) return;
  const list = $("#squad-list");
  if (deferWhileHidden(list, renderSquads)) return;
  const refocus = squadFocus(document.activeElement);
  const squads = state.squads ?? [];
  list.replaceChildren();
  list.append(...squads.map(squadRow));
  if (!squads.some((s) => !s.built_in)) {
    list.append(el("li", { class: "empty" }, "Group peers into squads of your own, then give a squad steps in a ",
      el("strong", { text: "Plan" }), "."));
  }
  refocus?.();
}

/** What puts the focus back once the squads are drawn again, when `focused` is in one: on the
 * same control, else its squad's Members, else New squad once the squad is gone. Null when the
 * focus is elsewhere. */
function squadFocus(focused) {
  const row = focused?.closest?.("#squad-list li.squad")?.id;
  if (!row) return null;
  return () => {
    const back = document.getElementById(focused.id) ?? document.getElementById(`${row}:toggle`) ?? $("#add-squad-btn");
    back?.focus({ preventScroll: true });
  };
}

/** The squads whose rows show their members, by name. */
function squadsOpen() {
  squadsOpen.names ??= new Set();
  return squadsOpen.names;
}

/** Squad `s`'s row (#4448): its name, its members' avatars, how many there are and are online,
 * and its actions; its members under it only while it is open. #any's are your allowlist, listed
 * above it: it only counts them. */
function squadRow(s) {
  const n = s.members.length;
  const online = s.members.filter((m) => m.online).length;
  // What each online member takes (it says in its hello); offline ones say when they connect.
  const takes = s.members.map((m) => {
    const peer = m.online ? state.peers.find((p) => p.name === m.name) : null;
    return peer ? { peer, about: squadMember(peer, providerLabel) } : null;
  });
  const none = online > 0 && takes.every((t) => !t?.about.takes);
  // A squad of your own named any, saved before #any was built in, hides it: it can only go.
  const hides = !s.built_in && s.name === "any";
  const open = !s.built_in && squadsOpen().has(s.name);
  const id = `squad:${s.name}`;
  return el("li", { class: "squad", id },
    avatar({ key: id, kind: "squad" }),
    el("div", { class: "who" },
      el("span", { class: "name", text: `#${s.name}` }),
      // Decorative: the count says how many are online, and Members who they are.
      s.built_in ? null : el("span", { class: "squad-faces", "aria-hidden": "true" }, s.members.map((m) =>
        avatar({ ...squadMemberKey(m), title: `${peerShown(m.name)} · ${m.online ? "online" : "offline"}` }, m.online, "small"))),
      el("span", { class: "sub", text: s.built_in
        ? `every peer on your allowlist · ${n} peer${n === 1 ? "" : "s"} · ${online} online`
        : `${n} member${n === 1 ? "" : "s"} · ${online} online` }),
      none ? el("span", { class: "squad-warning warn-text small", text: "No online member can take its steps now." }) : null,
      hides ? el("span", { class: "squad-warning warn-text small", text: "Saved before #any was built in: it hides the built-in #any (every peer on your allowlist). Remove it to use that one." }) : null),
    // #any is built in and follows your allowlist: there is nothing to change or remove.
    s.built_in
      ? el("div", { class: "row-actions" }, el("span", { class: "muted small", text: "Built in" }))
      : el("div", { class: "row-actions" },
        squadToggle(s, id, open),
        hides ? null : el("button", {
          type: "button", id: `${id}:edit`, class: "btn small", "aria-label": `Edit squad ${s.name}`,
          onclick: (e) => openSquadDialog(s, e.currentTarget),
        }, "Edit…"),
        el("button", {
          type: "button", id: `${id}:remove`, class: "icon-btn", title: `Remove squad ${s.name}`, "aria-label": `Remove squad ${s.name}`,
          onclick: () => removeSquad(s.name),
        }, icon(ICONS.trash))),
    // Its members, under it the card's full width.
    open ? el("ul", { class: "squad-members", id: `${id}:members`, "aria-label": `Members of squad ${s.name}` },
      s.members.map((m, i) => squadMemberNode(m, takes[i], `${id}:member:${encodeURIComponent(m.name)}`))) : null);
}

/** Members on squad `s`'s row (of id `row`): opens them under it, or closes them; the focus
 * stays on it as the list is drawn again. */
function squadToggle(s, row, open) {
  const id = `${row}:toggle`;
  return el("button", {
    type: "button", id, class: "btn link small peer-toggle", "aria-expanded": String(open),
    "aria-controls": open ? `${row}:members` : null, "aria-label": `Members of squad ${s.name}`,
    title: open ? "Hide its members" : "Show its members and what each does",
    onclick: () => {
      if (open) squadsOpen().delete(s.name);
      else squadsOpen().add(s.name);
      renderSquads();
      document.getElementById(id)?.focus();
    },
  }, "Members");
}

/** What squad member `m`'s avatar is drawn from: its endpoint id, or its name once it is off
 * your allowlist, where each name is one peer. */
function squadMemberKey(m) {
  const id = state.trusted?.find((t) => t.name === m.name)?.id;
  return { id, key: id ?? m.name };
}

/** Member `m` of an open squad: its state and what it runs, or why it takes no steps. `known` is
 * its connected peer with what that takes. */
function squadMemberNode(m, known, id) {
  const activity = m.online || m.paused ? peerState(known?.peer ?? m, state.tasks) : null;
  const runs = known?.about.takes
    ? ` · ${known.peer.capabilities.map(providerLabel).join(", ") || "team steps"}` : "";
  return el("li", {},
    avatar(squadMemberKey(m), m.online, "small"),
    squadMemberName(m, id),
    el("span", { class: "muted small", title: activity?.title,
      text: `${m.online ? "" : " · offline"}${activity ? ` · ${activity.squad}${runs}` : ""}`,
    }),
    known && !known.about.takes ? el("span", { class: "warn-text small", text: ` · takes no steps: ${known.about.why}` }) : null);
}

/** Member `m`'s name. How long its checks typically take, by folder, as your evidence runs say
 * (steps with checks go to the member that finishes them), is its tooltip: it shows while the
 * pointer or the focus is on the name, and Escape hides it. */
function squadMemberName(m, id) {
  const name = peerNameNode(m.name);
  if (!m.checks) return el("span", { class: "squad-member" }, name);
  const tip = el("span", {
    class: "squad-tip", id: `${id}:times`, role: "tooltip", hidden: true, text: `Typical check times ${m.checks}`,
  });
  // A tooltip drawn again while it showed is off the page: its listener goes at the next key.
  const escape = (press) => {
    if (press.key === "Escape" || !tip.isConnected) show(false);
  };
  const show = (on) => {
    tip.hidden = !on;
    if (on) document.addEventListener("keydown", escape);
    else document.removeEventListener("keydown", escape);
  };
  const node = el("span", {
    class: "squad-member", id, tabindex: "0", "aria-describedby": tip.id,
    onfocus: () => show(true),
    onblur: () => show(false),
    onmouseenter: () => show(true),
    onmouseleave: () => show(document.activeElement === node),
  }, name, tip);
  return node;
}

/** The steps of a team plan: its lines that are neither blank, comments nor claims, nor the continuation of a step's text. */
function teamStepCount(plan) {
  return planText.lineKinds(plan).filter(({ kind }) => kind === "step").length;
}

let taskLimitFolder = null;

function focusShareTasks(name) {
  [...$("#facts-shares").querySelectorAll("button[aria-label]")]
    .find((b) => b.getAttribute("aria-label") === `Editing task limit for ${name}`)?.focus({ preventScroll: true });
}

function openShareTasks(share) {
  prepareDialog("#share-tasks-dialog");
  if (buttonBusy($("#share-tasks-save"))) return;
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
  if (buttonBusy(save)) return;
  const name = taskLimitFolder;
  $("#share-tasks-error").textContent = "";
  try {
    await busyButton(save, "Saving…", async () => {
      const body = JSON.stringify({ tasks: $("#share-tasks").value });
      const { task_limit } = await api(`/api/shares/${encodeURIComponent(name)}/tasks`, { method: "PUT", body });
      const share = state.me.shares.find((s) => s.name === name);
      if (share) share.task_limit = task_limit;
    });
    $("#share-tasks-dialog").close();
    renderMe();
    focusShareTasks(name);
  } catch (err) {
    $("#share-tasks-error").textContent = err.message;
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

/** Disables Try checks and Save checks while the dialog loads, or but `except` while it runs
 * (busyButton: it keeps its focus). */
function checksDetectBusy(busy, except = null) {
  for (const button of [$("#checks-detect-try"), $("#checks-detect-save")]) {
    if (button !== except) button.disabled = busy;
  }
}

/** Opens the Checks dialog of shared folder `folder`; with `onlyIfProposed` (after Link repo),
 * only if its files propose checks it doesn't have. Answers whether the dialog is shown. */
async function openChecksDetect(folder, opener, onlyIfProposed = false) {
  const dialog = $("#checks-detect-dialog");
  const open = ++checksDetect.open;
  function show() {
    prepareDialog("#checks-detect-dialog");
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
    if (!dialog.open) dialog.showModal();
  }
  if (!onlyIfProposed) show();
  try {
    const res = await api(`/api/shares/${encodeURIComponent(folder)}/checks/proposed`);
    if (open !== checksDetect.open) return dialog.open;
    if (onlyIfProposed && !res.proposals.length) return false;
    if (onlyIfProposed) show();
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
    checksDetect.rows[0]?.keep.focus();
    return true;
  } catch (err) {
    if (open !== checksDetect.open) return dialog.open;
    if (!dialog.open) show();
    $("#checks-detect-status").textContent = "";
    $("#checks-detect-error").textContent = err.message;
    return true;
  } finally {
    if (open === checksDetect.open && dialog.open) checksDetectBusy(false);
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
  back?.focus({ preventScroll: true });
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
      row.result.replaceChildren(el("span", { class: "tag done", text: "Passed" }), ` ${r.outcome}${ran}`);
      continue;
    }
    row.keep.checked = false;
    row.result.replaceChildren(
      el("span", { class: "tag failed", text: "Failed" }),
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
  if (button.disabled || buttonBusy(button)) return;
  const { checks, error } = checksDetectPicked();
  $("#checks-detect-error").textContent = error ?? "";
  if (error) return;
  const open = checksDetect.open;
  checksDetectBusy(true, button);
  $("#checks-detect-status").textContent = "Trying the kept checks once on the default branch…";
  try {
    const res = await busyButton(button, "Trying…", () => api(`/api/shares/${encodeURIComponent(checksDetect.folder)}/checks/try`, {
      method: "POST",
      body: JSON.stringify({ checks, worker: $("#checks-detect-worker").value || null }),
    }));
    if (open === checksDetect.open) showChecksDetectResults(res);
  } catch (err) {
    if (open !== checksDetect.open) return;
    $("#checks-detect-status").textContent = "";
    showRequestError($("#checks-detect-error"), err);
  } finally {
    if (open === checksDetect.open) checksDetectBusy(false, button);
  }
}

async function saveChecksDetect(e) {
  e.preventDefault();
  const save = $("#checks-detect-save");
  if (save.disabled || buttonBusy(save)) return;
  const { checks, error } = checksDetectPicked();
  $("#checks-detect-error").textContent = error ?? "";
  if (error) return;
  const open = checksDetect.open;
  const folder = checksDetect.folder;
  checksDetectBusy(true, save);
  try {
    const res = await busyButton(save, "Saving…", () => api(`/api/shares/${encodeURIComponent(folder)}/checks`, {
      method: "PUT",
      body: JSON.stringify({ checks }),
    }));
    const share = state.me?.shares?.find((s) => s.name === folder);
    if (share) share.checks = res.checks;
    if (open === checksDetect.open) $("#checks-detect-dialog").close();
    renderMe();
    focusChecksDetect(folder);
    toast(`Saved the checks of ${folder}`);
  } catch (err) {
    if (open === checksDetect.open) $("#checks-detect-error").textContent = err.message;
  } finally {
    if (open === checksDetect.open) checksDetectBusy(false, save);
  }
}

let teamFolder = null;

function openTeamDialog(share, opener) {
  prepareDialog("#team-dialog");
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
    if (opener.isConnected) opener.focus({ preventScroll: true });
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

/// Runs a team plan request with `button` busy and saying `busy` (busyButton, so it keeps its
/// focus) and the form's other buttons held (aria-disabled, #2670); on success closes the dialog
/// and refreshes the card, on an error shows the server's words and keeps the text.
async function sendTeamPlan(button, busy, request, done) {
  if (buttonBusy(button)) return;
  const buttons = [...$("#team-form").querySelectorAll("button")].filter((b) => b !== button);
  $("#team-error").textContent = "";
  const release = holdButtons(buttons);
  const folder = teamFolder;
  try {
    await busyButton(button, busy, () => request(`/api/shares/${encodeURIComponent(folder)}/team`));
    $("#team-dialog").close();
    toast(done(folder));
    await loadState();
    // The card was rebuilt: focus the new button of the same folder.
    [...document.querySelectorAll("button[aria-label]")]
      .find((b) => b.getAttribute("aria-label") === `Team plan for ${folder}`)?.focus({ preventScroll: true });
  } catch (err) {
    $("#team-error").textContent = err.message;
  } finally {
    release();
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
    irreversible: true,
  });
  if (!ok) return;
  await sendTeamPlan($("#team-remove"), "Removing…", (url) => api(url, { method: "DELETE" }),
    (name) => `Removed the team plan for ${name}`);
}

// The squad the dialog changes (null: a new one), and the button that opened it.
let squadEditing = null;
let squadOpener = null;

function openSquadDialog(squad = null, opener = $("#add-squad-btn")) {
  prepareDialog("#squad-dialog");
  squadEditing = squad;
  squadOpener = opener;
  $("#squad-form").reset();
  $("#squad-error").textContent = "";
  $("#squad-h").textContent = squad ? `Edit squad #${squad.name}` : "New squad";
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
    $("#squad-error").textContent = `There is already a squad #${name}: use Edit… on it instead.`;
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
  const submit = $("#squad-form").querySelector('button[type="submit"]');
  if (buttonBusy(submit)) return;
  try {
    await busyButton(submit, "Saving…", () => api("/api/squads", { method: "POST", body: JSON.stringify({ name, members }) }));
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
    irreversible: true,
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
// Projects of one or more repositories (#1158, #4183): the project the dialog changes (null: a
// new one), the button that opened it, and what the agent refused of the form last: { field (its
// id), value, text }.
let projectEditing = null;
let projectOpener = null;
let projectRefused = null;

/** A project's repository in the Projects card: its owner/repo (organization/project/repository
 * on Azure Repos), the host it is on when known, and the folders linked to it. */
function projectRepoRow(r) {
  return el("li", {},
    el("span", { class: "mono", text: r.slug ?? r.repo }),
    r.host ? el("span", { class: "muted small", text: ` on ${r.host}` }) : null,
    r.folders.length
      ? el("span", { class: "muted small", text: ` · ${r.folders.join(", ")}` })
      : el("span", { class: "warn-text small", text: " · no folder linked to it: share one that is, so steps can work in it" }),
    r.hosts?.length
      ? el("span", { class: "warn-text small", text: ` · on several hosts, ${r.hosts.join(" and ")}: name one in Change…, as host/${r.slug}` })
      : null);
}

/** The repository project `p` is tracked as when it names no tracker: the one it was given first,
 * which `first` says only when another lands before it. Null for a new project, or one that names
 * a tracker. */
function projectFirst(p) {
  return p && !p.names_tracker ? p.first ?? p.repos[0]?.repo ?? null : null;
}

/** The Projects card: each project's repositories in the order their changes land, with their
 * hosts and the folders linked to each, its tracker, what to do with it, and why its documents
 * can't be read when none of its repositories can be (#4576). Drawn while it shows, else once it
 * shows again (#2332). */
function renderProjects() {
  if (deferUntilSettings(renderProjects)) return;
  const list = $("#project-list");
  if (!list || deferWhileHidden(list, renderProjects)) return;
  const projects = state.projects ?? [];
  const unreadId = (p, i) => (p.documents_problem ? `project-docs-problem-${i}` : null);
  list.replaceChildren(...projects.map((p, i) => el("li", { class: "project" },
    el("div", { class: "who" },
      el("span", { class: "name", text: p.name }),
      el("span", {
        class: "sub",
        text: `Tracked in ${p.tracker}${p.repos.length > 1 ? " · its pull requests merge in this order:" : ""}`,
      }),
      el(p.repos.length > 1 ? "ol" : "ul", { class: "project-repos" }, ...p.repos.map(projectRepoRow))),
    el("div", { class: "row-actions" },
      el("button", {
        type: "button", class: "btn small", "aria-label": `Lead on project ${p.name}`,
        onclick: () => developOnProject(p.name),
      }, "Lead"),
      el("button", {
        "data-icon": "documents",
        type: "button", class: "btn small", "aria-label": `Documents of project ${p.name}`,
        "aria-describedby": unreadId(p, i),
        onclick: (e) => docsView.open({ project: p.name }, e.currentTarget),
      }, "Documents"),
      el("button", {
        type: "button", class: "btn small", "aria-label": `Change project ${p.name}`,
        onclick: (e) => openProjectDialog(p, e.currentTarget),
      }, "Change…"),
      el("button", {
        type: "button", class: "icon-btn", title: `Remove project ${p.name}`, "aria-label": `Remove project ${p.name}`,
        onclick: () => removeProject(p.name),
      }, icon(ICONS.trash))),
    p.documents_problem
      ? el("p", {
        class: "project-docs-problem warn-text small", id: unreadId(p, i),
        text: `Its documents can't be read: ${p.documents_problem}`,
      })
      : null)));
  if (!projects.length) {
    list.append(el("li", { class: "empty" }, "Link an app's repositories, one or more, in a project: a lead plans them together, and their pull requests merge in order."));
  }
}

function openProjectDialog(project = null, opener = $("#add-project-btn")) {
  prepareDialog("#project-dialog");
  projectEditing = project;
  projectOpener = opener;
  projectRefused = null;
  $("#project-form").reset();
  drawFormProblems($("#project-form"), []);
  $("#project-error").textContent = "";
  $("#project-h").textContent = project ? `Change project ${project.name}` : "New project";
  const name = $("#project-name");
  name.value = project?.name ?? "";
  name.readOnly = !!project;
  $("#project-repos").value = (project?.repos ?? []).map((r) => r.repo).join("\n");
  $("#project-tracker").value = project?.names_tracker ? project.tracker : "";
  const first = projectFirst(project);
  $("#project-tracker-first").textContent = first
    ? `${first}, the first this project was given, while it is listed above, else the first repository`
    : "the first repository";
  $("#project-dialog").showModal();
  (project ? $("#project-repos") : name).focus();
}

/** The repositories the project form names, in order. */
function projectFormRepos() {
  return $("#project-repos").value.split(/[\s,]+/).filter(Boolean);
}

/** What keeps the project form from being saved (see formReady): what is missing, and what the
 * agent refused while that field still says it. */
function projectProblems() {
  const name = $("#project-name").value.trim();
  const problems = [];
  if (!name) {
    problems.push({ field: "project-name", text: "enter a name" });
  } else if (!projectEditing && (state.projects ?? []).some((p) => p.name === name)) {
    problems.push({ field: "project-name", text: `there is already a project ${name}: use Change… on it instead` });
  }
  if (!projectFormRepos().length) {
    problems.push({ field: "project-repos", text: "enter at least one repository" });
  }
  if (projectRefused && $(`#${projectRefused.field}`).value === projectRefused.value) problems.push(projectRefused);
  return problems;
}

async function submitProject(e) {
  e.preventDefault();
  const form = $("#project-form");
  const error = $("#project-error");
  const submit = $("#project-submit");
  if (buttonBusy(submit)) return;
  error.textContent = "";
  projectRefused = null;
  if (!formReady(form, projectProblems)) return;
  const name = $("#project-name").value.trim();
  const repos = projectFormRepos();
  const tracker = $("#project-tracker").value.trim();
  const first = projectFirst(projectEditing);
  // The fields can change while it saves: a refusal is of what they said now.
  const typed = Object.fromEntries(["project-name", "project-repos", "project-tracker"].map((id) => [id, $(`#${id}`).value]));
  try {
    await busyButton(submit, "Saving…", () => api("/api/projects", {
      method: "POST",
      body: JSON.stringify({ name, repos, ...(tracker ? { tracker } : first ? { first } : {}) }),
    }));
    $("#project-dialog").close();
    toast(`Project ${name} saved`);
  } catch (err) {
    const field = { name: "project-name", repos: "project-repos", tracker: "project-tracker" }[err.body?.field];
    if (!field) {
      error.textContent = err.message;
      return;
    }
    projectRefused = { field, value: typed[field], text: err.message };
    if (formReady(form, projectProblems)) error.textContent = "Not saved: what you typed was changed while it was saving. Save it again.";
  }
}

async function removeProject(name) {
  const ok = await confirmDialog({
    title: `Remove project ${name}?`,
    body: "Plans that name it will no longer check out. Its repositories and their folders stay as they are.",
    confirm: "Remove project",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  try {
    await api(`/api/projects/${encodeURIComponent(name)}`, { method: "DELETE" });
    toast(`Project ${name} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

function upsertTask(task, { live = false } = {}) {
  const i = state.tasks.findIndex((t) => t.id === task.id);
  const isNew = i < 0;
  if (isNew) state.tasks.push(task);
  else state.tasks[i] = task;
  // A live update's task is drawn with the others of its frame (#3184), only its own card made
  // again; the owner's own, now.
  if (live) requestRedraw("tasks", { rows: true });
  else renderTasks();
  syncAskTurn(task);
  if (!isNew && !["running", "waiting"].includes(task.status)) {
    const [text, kind] = taskEndedToast(task);
    toast(text, kind);
  }
}

/** What the toast says of task or step `t` that ended, and its kind: its status as its chip says
 * it (statusOfTask), so a timed-out step reads "timed out" and one whose peer went away "lost
 * contact", never "failed"; only Failed and Timed out are errors. */
function taskEndedToast(t) {
  const key = statusOfTask(t);
  const verb = { done: "finished", lost_contact: "lost contact", cancelling: "is cancelling" }[key]
    ?? (statusEntry(key)?.word ?? key).toLowerCase();
  const label = t.step ? `Step ${t.step}` : `Task #${t.id}`;
  return [`${label} ${verb}`, statusEntry(key)?.tone === "danger" ? "error" : ""];
}

async function cancelTask(t, button) {
  if (t.plan != null) {
    openCancelPlan(t, button);
    return;
  }
  try {
    await busyButton(button, "Cancelling…", () => api(`/api/tasks/${t.id}`, { method: "DELETE" }));
  } catch (err) {
    toast(err.message, "error");
  }
}

function openCancelPlan(task, opener) {
  const steps = state.tasks.filter((s) => s.plan === task.plan);
  // A step's pull request while it may be open: open on its card, else while the step goes on.
  const pullOf = (s) => {
    const pr = s.pull ?? s.progress?.pull;
    const open = s.card?.pull?.state;
    return pr && (open ? open === "open" : ["running", "waiting"].includes(s.status)) ? pr : null;
  };
  const running = steps.filter((s) => s.status === "running").map((s) => `${s.step} on ${s.target}`);
  const waiting = steps.filter((s) => s.status === "waiting").map((s) => {
    const pr = pullOf(s);
    return `${s.step}${s.target ? ` on ${s.target}` : ""}${pr ? ` (pull request #${pr.number})` : ""}`;
  });
  const pulls = steps.flatMap((s) => {
    const pr = pullOf(s);
    return pr ? [`#${pr.number} (${s.step})`] : [];
  });
  const dialog = prepareDialog("#cancel-plan-dialog");
  const form = $("#cancel-plan-form");
  const button = $("#cancel-plan-submit");
  const error = $("#cancel-plan-error");
  const field = $("#cancel-plan-why");
  $("#cancel-plan-h").textContent = `Cancel plan ${task.plan}?`;
  $("#cancel-plan-impact").textContent = running.length
    ? `These running steps and their model sessions stop: ${running.join(", ")}.`
    : "No step is running now.";
  $("#cancel-plan-waiting").textContent = waiting.length
    ? `These waiting steps won't run: ${waiting.join(", ")}.` : "No step is waiting to run.";
  $("#cancel-plan-pulls").textContent = pulls.length
    ? `These pull requests stay open: ${pulls.join(", ")}.` : "No open pull requests are known.";
  field.value = "";
  error.textContent = "";
  let closed = false;
  const submit = async (event) => {
    event.preventDefault();
    error.textContent = "";
    const why = field.value.trim();
    try {
      await busyButton(button, "Cancelling…", async () => {
        await api(`/api/tasks/${task.id}`, { method: "DELETE", ...(why ? { body: JSON.stringify({ why }) } : {}) });
        if (!closed) dialog.close();
      });
    } catch (err) {
      if (closed) toast(err.message, "error");
      else error.textContent = err.message;
    }
  };
  form.addEventListener("submit", submit);
  dialog.addEventListener("close", () => {
    closed = true;
    form.removeEventListener("submit", submit);
    if (opener.isConnected) opener.focus({ preventScroll: true });
    else document.getElementById(`plan-${task.plan}`)?.focus();
  }, { once: true });
  dialog.showModal();
  $("#cancel-plan-back").focus();
}

async function retryStep(t, choice) {
  const key = stepRetryKey(t, choice);
  const errorKey = stepRetryErrorKey(t, choice);
  if (stepRetryRequests.has(key)) return;
  // Resuming a run a plan still builds on (base=, #2534) would do its work again: ask first.
  const continuedBy = choice.kind === "resume" && typeof planContinuedBy === "function"
    ? planContinuedBy(state.tasks ?? [], t.run) : null;
  if (continuedBy != null && (!await planContinuedConfirm(continuedBy, t.run) || stepRetryRequests.has(key))) return;
  // The button pressed is drawn again, busy (#2670): it keeps the focus it had.
  const mark = `${choice.fix ? "fix:" : ""}${key}`;
  const focused = document.activeElement?.getAttribute?.("data-step-retry") === mark;
  const refocus = () => {
    if (focused) document.querySelector(`[data-step-retry="${CSS.escape(mark)}"]`)?.focus();
  };
  // Try the merge again sends an idempotency key, so that a retry can't merge twice.
  const merge = choice.kind === "merge";
  const headers = merge ? { "Idempotency-Key": requestKey(`merge:${key}`) } : undefined;
  stepRetryRequests.add(key);
  if (choice.fix) stepRetryRequests.add(`fix:${key}`);
  stepRetryErrors.delete(errorKey);
  renderTasks();
  refocus();
  try {
    const result = await api(choice.url, { method: "POST", body: JSON.stringify(choice.body), ...(headers ? { headers } : {}) });
    if (merge) requestKey(`merge:${key}`, true);
    if (choice.kind === "resume") {
      if (result.run && !state.runs.some((r) => r.id === result.run)) {
        state.runs.push({ id: result.run, resumes: t.run, plan: result.plan });
        renderTasks();
      }
      await loadRuns().catch((err) => toast(err.message, "error"));
    } else if (result.message) toast(result.message);
  } catch (err) {
    // A head that moved on since the card showed it (#2623): said so, and the next try, of the
    // head the card shows by then, is a request of its own.
    if (merge && err.body?.reason === "changed") requestKey(`merge:${key}`, true);
    stepRetryErrors.set(errorKey, approvalRefusal(err));
  } finally {
    stepRetryRequests.delete(key);
    stepRetryRequests.delete(`fix:${key}`);
    renderTasks();
    refocus();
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
    if (opener.isConnected) opener.focus({ preventScroll: true });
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
  // Its toolbar (ui/pane-sections.js) sorts them; each card carries what the find bar reads.
  const shown = typeof paneSectionShow === "function" ? paneSectionShow("approvals", approvals, renderApprovals) : approvals;
  const found = (node, a) => (typeof paneFindTag === "function" ? paneFindTag(node, paneFindApprovalRecord(a)) : node);
  // Each card is where the Needs you strip's item for it goes (ui/app/27-needs-you.js).
  const card = (a) => {
    const node = found(approvalItem(a), a);
    node.setAttribute("data-approval", String(a.id));
    node.setAttribute("tabindex", "-1");
    return node;
  };
  list.replaceChildren(...shown.map(card));
  if (typeof renderNeedsYou === "function") renderNeedsYou();
}

/** Approval request `a`'s card in Waiting for your approval. */
function approvalItem(a) {
  // A plan step's approval to share your knowledge beyond its scope (#1551) has its own answers.
  if (a.knowledge) return knowledgeApprovalItem(a);
  // A peer's request to approve its pull request (#1128): Approve or Decline, a note optional.
  const pull = Boolean(a.pull_request);
  const note = el("textarea", {
    rows: "2", class: "approval-note", maxlength: "500", "aria-label": `Note for request ${a.id}`,
    placeholder: pull ? "Note (optional, sent with a decline)"
      : a.changes ? "Note (required to ask for changes or reject)" : "Note (required to reject)",
  });
  // Its note is Markdown: Edit / Preview shows it as it will look.
  const noteBox = mdPreview.attach(note, { name: `the note for request ${a.id}`, shown: "note" }).box;
  const error = el("p", { class: "form-error", role: "alert" });
  // approve: true, "changes" or false (reject). Approve sends an idempotency key, so that a
  // retry can't approve twice (#2670).
  const answer = async (how, button) => {
    // One answer at a time: the others do nothing while one is sent.
    if ([...button.parentNode.children].some(buttonBusy)) return;
    if (how !== true && !pull && !note.value.trim()) {
      error.textContent = how === "changes" ? "Say what to change." : "Say why you reject it.";
      note.focus();
      return;
    }
    error.textContent = "";
    const busy = how === true ? "Approving…" : how === "changes" ? "Asking…" : pull ? "Declining…" : "Rejecting…";
    try {
      await busyButton(button, busy, (key) => api(`/api/approvals/${a.id}`, {
        method: "POST",
        ...(how === true ? { headers: { "Idempotency-Key": key } } : {}),
        body: JSON.stringify({ approved: how === true, changes: how === "changes", note: note.value }),
      }));
      toast(pull
        ? how === true ? "Approved: it posts an approving review with its GitHub account" : "Declined: the boss asks someone else"
        : how === true ? "Approved" : how === "changes" ? "Asked for changes: the work is done again, then you're asked again" : "Rejected");
    } catch (err) {
      // Refused while the agent restarts in a moment (#1800): a notice, the note kept.
      showRequestError(error, err);
    }
  };
  // What a peer asks you to approve is text from outside (#2624): each link shows its host.
  const details = el("details", { open: pull }, el("summary", { text: "What you're approving" }),
    el("div", { class: "result", tabindex: "0" }, renderMarkdown(a.text, { untrusted: true })));
  if (a.plan_signoff) details.append(approvalChanges(a.id, details));
  return el("li", { class: `task approval${pull ? " pull-approval" : ""}` },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", text: `${a.title} · from ${a.from}` }),
      statusNode("needs_you")),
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
}

// ---------- evidence runs ----------
let runListsRequest = 0;
/** The state already brought the task cards' run lists. On a runs event, refresh them
 * in the same request as the visible card's page. */
async function loadRuns({ hold = null, lists = false } = {}) {
  await panePagesSection("runs")?.reload({ hold, lists });
}

function showScheduleRuns(name) {
  paneFindClear();
  needsYouOpenCard("runs");
  panePagesSection("runs").bar.setFilters({ schedule: [name] });
  const heading = $("#runs-h");
  heading.setAttribute("tabindex", "-1");
  heading.focus();
  heading.scrollIntoView?.({ block: "start" });
}

function keepRunRows(rows) {
  // A find or a chip hides rows, not the task cards' links to runs already read.
  const ids = new Set(rows.map((r) => r.id));
  const other = (state.runs ?? []).filter((r) => !ids.has(r.id));
  keepRunLists([...rows, ...other], null);
}

/** Keeps evidence runs `runs` and `res`'s run lists (null: those kept are newer): how runs resume
 * each other, the automatic resumes still to come and the runs later plans superseded, which the
 * plan cards show. Draws the tasks again if they changed. */
function keepRunLists(runs, res) {
  const links = res ? res.run_links ?? [] : state.runLinks ?? [];
  const pending = res ? res.auto_resumes ?? [] : state.autoResumes ?? [];
  const superseded = res ? res.run_superseded ?? [] : state.runSuperseded ?? [];
  const saved = res ? res.saved_runs ?? [] : state.savedRuns ?? [];
  const changed = JSON.stringify([runs, links, pending, superseded, saved])
    !== JSON.stringify([state.runs, state.runLinks ?? [], state.autoResumes ?? [], state.runSuperseded ?? [], state.savedRuns ?? []]);
  Object.assign(state, { runs, runLinks: links, autoResumes: pending, runSuperseded: superseded, savedRuns: saved });
  if (changed) renderTasks();
}

/** Reads what the task cards show of the evidence runs when a runs event arrives:
 * the run lists and the runs resuming now (GET /api/runs?lists=true), not the saved runs. Keeps
 * them unless `hold()`, asked once they are read, says they wait (live updates paused). */
async function loadRunLists({ hold = null, path = "/api/runs?lists=true" } = {}) {
  const request = ++runListsRequest;
  const res = await api(path);
  if (request !== runListsRequest || hold?.()) return;
  const resuming = res.resuming ?? [];
  const going = new Set(resuming.map((r) => r.id));
  // The saved runs (each says its `steps_done`) stay as their section read them; the runs
  // resuming now are these.
  const saved = (state.runs ?? []).filter((r) => "steps_done" in r && !going.has(r.id));
  keepRunLists([...saved, ...resuming], res);
  return res;
}

function runCardSummary(r) {
  const verdict = r.pull_request_checks_passed ? "PR checks passed"
    : r.claims ? (r.passed ? "Pass" : "Fail") : "No claims";
  const counts = `${r.proven}/${r.claims} claims proven · ${r.steps_done}/${r.steps} steps done`;
  return { title: r.title, verdict, counts };
}

/** Evidence run `r`'s card (GET /api/runs), tagged with what the pane's find bar reads of it. */
function runCard(r) {
  const summary = runCardSummary(r);
  const status = r.passed || r.pull_request_checks_passed ? "done" : r.claims ? "failed" : "skipped";
  const links = [];
  if (r.resumes) links.push(" · Resumes run ", resumeRunLink(r.resumes));
  if (r.resumed_by?.length) links.push(" · Resumed by run ", ...r.resumed_by.flatMap((id, i) => [i ? ", " : null, resumeRunLink(id)]));
  const card = el("li", { class: "run-item", id: `run-${r.id}` },
    // Named by what it shows, its title and verdict (WCAG 2.5.3); its id is in its title.
    el("button", { type: "button", class: "run-open", onclick: () => openRun(r.id, summary), title: `Evidence run ${r.id}` },
      // What it was about is prose: its id only when it has no title.
      el("span", { class: r.title ? "task-title run-title" : "task-title", text: r.title || r.id }),
      " ",
      el("span", { class: `tag ${status}`, text: summary.verdict })),
    el("div", { class: "task-meta" }, r.schedule ? `Scheduled: ${r.schedule} · ` : null,
      `${r.plan != null ? `Plan ${r.plan} · ` : ""}${stamp(r.started_unix * 1000)} · ${summary.counts}`, ...links));
  // What the pane's find bar (ui/pane-find.js) reads of it.
  return typeof paneFindTag === "function" ? paneFindTag(card, paneFindRunRecord(r, status)) : card;
}

// ---------- run performance ----------
// The Performance view (#2267): where the plan runs' time and premium requests went, from the
// ledger the boss keeps of each run as it goes, as GET /api/runs/stats answers it (what
// `proofkin runs stats --json` prints). Each run: its time by what it went to and its premium
// requests by step, largest first, its totals, where its models spent their time as its members
// timed each attempt (#2470), and its bottleneck flags, each with its evidence
// and the plan change it suggests. Then the tasks per day and per member. Its filters are the
// command's --since and --plan; the page infers none of it. The filter the shown answer is of
// (`filter`), the tab open, the answer shown, the request whose answer it shows (a later one,
// or closing the dialog, leaves an earlier's unshown), and the button that opened the dialog.
const runStats = { filter: { since: "", plan: "" }, tab: "runs", shown: null, request: 0, opener: null };
const RUN_STATS_TABS = ["runs", "days", "members"];
/** What a part of a run's time went to, in the command's words (src/run_stats.rs). */
const RUN_STATS_PARTS = {
  plan_waits: "Plan's waits", slot: "Slot and hourly-limit waits", member: "Member waits", model: "Model",
  checks: "Checks", ci: "CI", other: "Other",
};
/** Each bottleneck flag, by its kind (src/run_bottlenecks.rs), in a few words. */
const RUN_STATS_FLAGS = {
  placed_often: "Placed over and over", many_cancellations: "Many cancellations", model_time_cap: "Model time cap",
  suite_in_round: "Test suite in a round", member_wait: "Waited for its member", slot_waits: "Long waits for slots",
  slow_check: "Slow check", docs_on_costly_model: "Docs on a costly model",
  shell_tests: "Tests in the model's shell", loaded_machine: "Loaded machine", rate_limits: "Rate limits",
};
/** Each kind of tool call and class of shell command an attempt's time is split by
 * (src/llm/timing.rs), in the command's words. */
const RUN_STATS_TOOL_KINDS = { shell: "Shell", read: "Reads and searches", edit: "Edits", mcp: "MCP tools", other: "Other tools" };
const RUN_STATS_SHELL_CLASSES = { build: "build", test: "test", git: "git", other: "other" };

/** Opens Run performance from `opener` (focus goes back to it as it closes), with the filter
 * its shown answer is of, and asks for that answer again. */
async function openRunStats(opener) {
  prepareDialog("#run-stats-dialog");
  runStats.opener = opener ?? null;
  $("#run-stats-since").value = runStats.filter.since;
  $("#run-stats-plan").value = runStats.filter.plan;
  selectRunStatsTab(runStats.tab);
  const dialog = $("#run-stats-dialog");
  if (!dialog.open) dialog.showModal();
  $("#run-stats-since").focus();
  await loadRunStats(runStats.filter);
}

/** Asks for the stats of `filter` ({ since, plan }, as typed). Meanwhile the answer shown stays,
 * and Show runs says it is showing; the answer takes its place. A filter the agent refuses is
 * said under the form in its words, the field it is about marked and focused, what was typed
 * kept. */
async function loadRunStats(filter) {
  const ask = ++runStats.request;
  const query = new URLSearchParams();
  if (filter.since) query.set("since", filter.since);
  if (filter.plan) query.set("plan", filter.plan);
  // Which of its runs are saved, whether or not the runs card read their page (#3505).
  query.set("saved", "true");
  const path = `/api/runs/stats?${query}`;
  const error = $("#run-stats-error");
  error.textContent = "";
  for (const id of ["#run-stats-since", "#run-stats-plan"]) $(id).removeAttribute("aria-invalid");
  runStatsBusy(true);
  if (!runStats.shown) $("#run-stats-said").textContent = "Reading the runs' ledgers…";
  let stats;
  try {
    stats = await api(path);
  } catch (err) {
    if (ask !== runStats.request) return;
    runStatsBusy(false);
    if (!runStats.shown) $("#run-stats-said").textContent = "";
    showRequestError(error, err);
    const wrong = err.status === 400 ? runStatsWrongField(filter) : null;
    if (wrong) {
      $(wrong).setAttribute("aria-invalid", "true");
      $(wrong).focus();
    }
    return;
  }
  if (ask !== runStats.request) return;
  runStatsBusy(false);
  runStats.filter = filter;
  runStats.shown = stats;
  renderRunStats(stats);
}

/** Show runs and the tabs' panels while a request for the stats runs (`busy`), and after. */
function runStatsBusy(busy) {
  const button = $("#run-stats-submit");
  button.disabled = busy;
  button.textContent = busy ? "Showing…" : "Show runs";
  for (const tab of RUN_STATS_TABS) {
    const panel = $(`#run-stats-panel-${tab}`);
    if (busy) panel.setAttribute("aria-busy", "true");
    else panel.removeAttribute("aria-busy");
  }
}

/** The field of `filter` the agent refused, read as it reads them (src/run_stats.rs,
 * Filter::of_query): `since` first, a whole number and m, h or d, more than no time and no more
 * ms than a u64 holds; then `plan`, a plan's ID, a u64. Null when both read well. */
function runStatsWrongField(filter) {
  const limit = 2n ** 64n;
  const since = /^(\d+)([mhd])$/.exec(filter.since);
  const ms = since ? BigInt(since[1]) * { m: 60_000n, h: 3_600_000n, d: 86_400_000n }[since[2]] : 0n;
  if (filter.since && !(ms > 0n && ms < limit)) return "#run-stats-since";
  const plan = /^\+?(\d+)$/.exec(filter.plan);
  if (filter.plan && !(plan && BigInt(plan[1]) < limit)) return "#run-stats-plan";
  return null;
}

/** Shows `stats`: what they are of, in the status line; each run on the Runs tab, and the tasks
 * per day and per member on theirs; or, while no run has a ledger, what fills the view. */
function renderRunStats(stats) {
  const runs = stats.runs ?? [];
  $("#run-stats-said").textContent = runStatsSaid(stats);
  const empty = !runs.length;
  $("#run-stats-tabs").hidden = empty;
  $("#run-stats-empty").hidden = !empty;
  const skipped = runStatsSkipped(stats.skipped ?? []);
  if (empty) {
    for (const tab of RUN_STATS_TABS) $(`#run-stats-panel-${tab}`).replaceChildren();
    $("#run-stats-empty").replaceChildren(runStatsEmpty(stats), ...(skipped ? [skipped] : []));
  } else {
    $("#run-stats-empty").replaceChildren();
    $("#run-stats-panel-runs").replaceChildren(
      el("ol", { class: "run-stats-runs", "aria-label": "Runs, newest first" }, ...runs.map(runStatsRunNode)),
      ...(skipped ? [skipped] : []));
    $("#run-stats-panel-days").replaceChildren(runStatsCounts(stats.days ?? [], {
      caption: "Each day (UTC), newest first: the tasks these runs placed that day",
      head: "Day", name: (row) => runStatsDay(row.day),
    }));
    $("#run-stats-panel-members").replaceChildren(runStatsCounts(stats.members ?? [], {
      caption: "Each member, the one with the most tasks first: the tasks these runs placed on it",
      head: "Member", name: (row) => peerNameNode(row.member, { class: "whole-word" }),
    }));
  }
  selectRunStatsTab(runStats.tab);
}

/** What `stats` are of, as the command says it: whose runs, since when, how many, and the runs
 * left out. */
function runStatsSaid(stats) {
  const which = stats.plan != null ? `Plan ${stats.plan}'s runs` : "Plan runs";
  const since = stats.since && stats.since_unix_ms != null ? ` in the last ${stats.since} (since ${stamp(stats.since_unix_ms)})` : "";
  let said = `${which}${since}, from their ledgers: ${nOf((stats.runs ?? []).length, "run")}.`;
  if (stats.without_ledger) {
    said += ` Left out: ${nOf(stats.without_ledger, "run")} without a ledger, from before ledgers were kept or not plan runs.`;
  }
  if (stats.skipped?.length) said += ` Skipped: ${nOf(stats.skipped.length, "ledger")} that can't be read.`;
  return said;
}

/** What the view says while no run of `stats` has a ledger: without filters, what fills it;
 * with them, a button that shows every run. */
function runStatsEmpty(stats) {
  if (stats.since || stats.plan != null) {
    return el("p", { class: "empty" }, "No run with a ledger matches these filters. ",
      el("button", { type: "button", class: "btn small", id: "run-stats-every", onclick: showEveryRunStats }, "Show every run"));
  }
  return el("p", { class: "empty" }, "No run has a ledger yet. Run a ", el("strong", { text: "Plan" }),
    ": the boss keeps a ledger of each plan run as it goes, and where its time and premium requests went shows here.");
}

/** Empties the filters and asks for every run's stats. */
async function showEveryRunStats() {
  $("#run-stats-since").value = "";
  $("#run-stats-plan").value = "";
  $("#run-stats-since").focus();
  await loadRunStats({ since: "", plan: "" });
}

/** The ledgers the stats skipped, each with why (never what it says), or null. */
function runStatsSkipped(skipped) {
  if (!skipped.length) return null;
  return el("div", { class: "run-stats-skipped" },
    el("h3", { text: `Ledgers skipped: ${skipped.length}` }),
    el("ul", {}, ...skipped.map((s) => el("li", {}, "Run ", el("span", { class: "mono whole-word", text: s.run }), ...wholeWords(`: ${s.why}`)))));
}

/** Whether run `id` is a saved evidence run, which opens in the page: one the page read, or one
 * the shown stats say is saved (their `saved_runs`). */
function runStatsSaved(id) {
  return Object.hasOwn(runStats.shown?.saved_runs ?? {}, id)
    || (state.runs ?? []).some((r) => r.id === id && typeof r.started_unix === "number");
}

/** Saved run `id`'s title, as the shown stats or the runs read have it. */
function runStatsTitle(id) {
  const saved = runStats.shown?.saved_runs ?? {};
  return (Object.hasOwn(saved, id) ? saved[id] : null) || state.runs?.find((r) => r.id === id)?.title || null;
}

/** Run `run` of the stats, the `i`th: its plan and id, with its evidence run to open when it is
 * saved; what it was about, its issue, the run it resumes and when it started and finished; its
 * totals; where its time and premium requests went; and its bottleneck flags. */
function runStatsRunNode(run, i) {
  const id = `run-stats-run-${i}`;
  const saved = runStatsSaved(run.run);
  const title = saved ? runStatsTitle(run.run) : null;
  const runId = (text) => el("span", { class: "mono whole-word", text });
  const meta = [];
  if (run.issue) meta.push(...wholeWords(run.issue), " · ");
  if (run.resumes) {
    meta.push("Resumes run ", runStatsSaved(run.resumes) && typeof resumeRunLink === "function" ? resumeRunLink(run.resumes) : runId(run.resumes), " · ");
  }
  meta.push(`Started ${stamp(run.started_unix_ms)} · `, run.finished_unix_ms != null
    ? `finished ${stamp(run.finished_unix_ms)}`
    : `not finished, its ledger last written ${stamp(run.updated_unix_ms)}`);
  return el("li", { class: "run-stats-run", "data-run": run.run },
    el("div", { class: "run-stats-run-head" },
      el("h3", { id: `${id}-h` }, ...(run.plan != null ? [`Plan ${run.plan} · run `] : ["Run "]), runId(run.run)),
      saved ? el("button", {
        type: "button", class: "btn small", "aria-label": `Open evidence run ${run.run}`, onclick: () => openRun(run.run, { title }),
      }, "Open evidence run") : null),
    title ? el("p", { class: "small" }, ...wholeWords(title)) : null,
    el("p", { class: "task-meta" }, ...meta),
    el("p", { class: "small run-stats-totals" }, runStatsTotals(run.totals ?? {})),
    el("div", { class: "run-stats-split" }, runStatsTime(run), runStatsPremium(run)),
    runStatsTiming(run.timing),
    runStatsFlags(run.bottlenecks ?? []));
}

/** Where a run's models spent their time, as its members timed each attempt (#2470): its tool
 * calls by kind with the shell's by class, its model turns, its machines' load and its checks'
 * builds apart from their runs. Null for a run whose members timed no attempt. */
function runStatsTiming(timing) {
  if (!timing) return null;
  const kinds = timing.kinds ?? [];
  const shell = timing.shell ?? [];
  const lines = [];
  const p = timing.provider;
  if (p) {
    const said = [`${nOf(p.turns, "model turn")} for ${spanText(p.ms)}`];
    if (p.first_token_ms) said.push(`${spanText(p.first_token_ms)} to their first tokens`);
    if (p.retries) said.push(p.retries === 1 ? "1 retry" : `${p.retries} retries`);
    if (p.rate_limit_wait_ms) said.push(`${spanText(p.rate_limit_wait_ms)} waiting on rate limits`);
    lines.push(el("p", { class: "small" }, said.join(", ")));
  }
  const load = timing.load;
  if (load) {
    const said = [];
    if (load.cpu_avg != null) {
      let cpu = `processor ${load.cpu_avg}% on average`;
      if (load.cpu_peak != null) cpu += `, ${load.cpu_peak}% at the most`;
      if (load.cpu_busy_percent != null) cpu += `, ${load.cpu_busy_percent}% of the time at or above 90%`;
      said.push(cpu);
    }
    if (load.memory_available_avg != null) {
      let memory = `memory available ${machineGib(load.memory_available_avg)} on average`;
      if (load.memory_available_min != null) memory += `, ${machineGib(load.memory_available_min)} at the least`;
      said.push(memory);
    }
    if (load.other_tasks_avg != null) said.push(`other tasks ${load.other_tasks_avg} on average, ${load.other_tasks_peak} at the most`);
    if (said.length) lines.push(el("p", { class: "small" }, `Load (${nOf(load.samples, "sample")}): ${said.join("; ")}`));
  }
  for (const check of timing.checks ?? []) {
    const parts = [];
    if (check.build_ms != null) parts.push(`build ${spanText(check.build_ms)}`);
    if (check.run_ms != null) parts.push(`run ${spanText(check.run_ms)}`);
    lines.push(el("p", { class: "small" }, "Check ", el("span", { class: "mono whole-word", text: check.check }),
      `: ${spanText(check.ms)} in ${nOf(check.runs, "run")}${parts.length ? ` (${parts.join(", ")})` : ""}`));
  }
  const row = (name, calls, ms) => el("tr", {},
    el("th", { scope: "row", text: name }),
    el("td", { class: "num", text: String(calls) }),
    el("td", { class: "num", text: spanText(ms) }));
  const table = kinds.length ? el("table", { class: "run-stats-table" },
    el("caption", { text: "Tool calls by kind, the longest first, the shell's by class under it" }),
    el("thead", {}, el("tr", {},
      el("th", { scope: "col", text: "Kind" }), el("th", { scope: "col", class: "num", text: "Calls" }),
      el("th", { scope: "col", class: "num", text: "Time" }))),
    el("tbody", {}, ...kinds.flatMap((k) => [row(RUN_STATS_TOOL_KINDS[k.kind] ?? runStatsWords(k.kind), k.calls, k.ms),
      ...(k.kind === "shell" ? shell.map((c) => row(`Shell: ${RUN_STATS_SHELL_CLASSES[c.class] ?? c.class}`, c.calls, c.ms)) : [])])))
    : el("p", { class: "muted small", text: "Tool calls: none timed." });
  return el("div", { class: "run-stats-timing" },
    el("h4", { text: `Inside its models (${nOf(timing.attempts, "attempt")} timed): ${spanText(timing.model_ms)} of model time` }),
    table, ...lines);
}

/** A run's totals in words, as the command says them: its tasks, those done and cancelled, its
 * attempts, rounds, moves and refusals, and the tokens and cost its tasks reported. */
function runStatsTotals(t) {
  const parts = [`${nOf(t.tasks ?? 0, "task")}: ${t.done ?? 0} done, ${t.cancelled ?? 0} cancelled`,
    nOf(t.attempts ?? 0, "attempt"), nOf(t.rounds ?? 0, "round"), nOf(t.moves ?? 0, "move"), nOf(t.refusals ?? 0, "refusal")];
  const tokens = (n) => (n == null ? "not reported" : n.toLocaleString());
  if (t.input_tokens != null || t.output_tokens != null) parts.push(`tokens: ${tokens(t.input_tokens)} in, ${tokens(t.output_tokens)} out`);
  if (t.cost_usd != null) parts.push(`cost: $${t.cost_usd.toFixed(2)}`);
  return parts.join(" · ");
}

/** Where run `run`'s time went, largest first, each part with its share of the whole: its steps'
 * wall time added up (steps that ran at once each count). */
function runStatsTime(run) {
  const wall = run.totals?.wall_ms ?? 0;
  const parts = run.time_by_part ?? [];
  if (!parts.length) return el("p", { class: "muted small", text: "Time: none recorded yet." });
  return el("table", { class: "run-stats-table" },
    el("caption", { text: `Time: ${spanText(wall)} in all, its steps' times added up` }),
    el("thead", {}, el("tr", {},
      el("th", { scope: "col", text: "Went to" }), el("th", { scope: "col", class: "num", text: "Time" }),
      el("th", { scope: "col", class: "num", text: "Share" }))),
    el("tbody", {}, ...parts.map((part) => {
      const share = wall ? Math.min(100, (part.ms * 100) / wall) : null;
      const bar = share == null ? null : el("span", { class: "run-stats-bar", "aria-hidden": "true" }, el("span"));
      if (bar) bar.firstElementChild.style.width = `${share}%`;
      return el("tr", {},
        el("th", { scope: "row" }, ...runStatsPart(part)),
        el("td", { class: "num", text: spanText(part.ms) }),
        el("td", { class: "num" }, bar, share == null ? "" : `${Math.round(share)}%`));
    })));
}

/** What `part` of a run's time went to, as words: a check by its name. */
function runStatsPart(part) {
  if (part.part === "checks" && part.check) return ["Check ", el("span", { class: "mono whole-word", text: part.check })];
  return wholeWords(RUN_STATS_PARTS[part.part] ?? runStatsWords(part.part));
}

/** Where run `run`'s premium requests went, the step whose tasks used the most first; or that
 * none of its tasks reported any. */
function runStatsPremium(run) {
  const all = run.totals?.premium_requests;
  if (all == null) return el("p", { class: "muted small", text: "Premium requests: none reported." });
  return el("table", { class: "run-stats-table" },
    el("caption", { text: `Premium requests: ${runStatsAmount(all)} in all` }),
    el("thead", {}, el("tr", {},
      el("th", { scope: "col", text: "Step" }), el("th", { scope: "col", class: "num", text: "Premium requests" }))),
    el("tbody", {}, ...(run.premium_requests_by_step ?? []).map((s) => el("tr", {},
      el("th", { scope: "row" }, ...wholeWords(s.step)),
      el("td", { class: "num", text: runStatsAmount(s.premium_requests) })))));
}

/** A run's bottleneck flags `flags`, in their order: each what it found, its evidence and the
 * plan change it suggests. */
function runStatsFlags(flags) {
  if (!flags.length) return el("p", { class: "muted small", text: "No bottleneck flagged." });
  return el("div", { class: "run-stats-flags" },
    el("h4", { text: `Bottlenecks: ${flags.length}` }),
    el("ul", { class: "run-stats-flag-list" }, ...flags.map((flag) => el("li", { class: "run-stats-flag", "data-flag": flag.flag },
      el("span", { class: "badge warn", text: RUN_STATS_FLAGS[flag.flag] ?? runStatsWords(flag.flag) }),
      el("p", {}, ...wholeWords(flag.says)),
      el("dl", { class: "run-stats-facts" },
        ...Object.entries(flag).filter(([key]) => !["flag", "says", "fix"].includes(key)).map(([key, value]) => {
          const [what, said] = runStatsFact(key, value);
          return el("div", {}, el("dt", { text: what }), el("dd", {}, ...said));
        })),
      el("p", { class: "run-stats-fix" }, el("strong", { text: "Fix:" }), " ", ...runStatsCode(flag.fix))))));
}

/** Fact `key` of a bottleneck flag's evidence, its `value` as the API gives it, as [what it is,
 * its value as the parts of a text]: the step, round, member, model, check or wait, its numbers,
 * and the threshold they passed. */
function runStatsFact(key, value) {
  const peers = (names) => names.flatMap((name, i) => [i ? ", " : "", peerNameNode(name, { class: "whole-word" })]).filter((p) => p !== "");
  const words = (text) => wholeWords(String(text));
  const yes = (on) => [on ? "yes" : "no"];
  switch (key) {
    case "step": return ["Step", words(value)];
    case "rounds": return ["Its pull request's rounds", yes(value)];
    case "members": return ["Placed on, in order", peers(value ?? [])];
    case "member": return ["Member", value == null ? ["none: it waited at the boss"] : [peerNameNode(value, { class: "whole-word" })]];
    case "model": return ["Model", value == null ? ["not reported"] : words(value)];
    case "steps": return ["Steps, the most first", words((value ?? []).join(", "))];
    case "attempts": return ["Attempts used", [String(value)]];
    case "capped": return ["Stopped by the cap", [`${(value ?? []).length === 1 ? "attempt" : "attempts"} ${(value ?? []).join(", ")}`]];
    case "finished": case "passed": return [key === "passed" ? "Passed" : "Finished", yes(value)];
    case "by_timeout": return ["By a timeout", [String(value)]];
    case "by_pause": return ["By a pause", [String(value)]];
    case "round": return ["Round", [value == null ? "none" : String(value)]];
    case "round_kind": return ["Kind of round", [{ ci: "CI fix", conflict: "conflict", review: "review" }[value] ?? value ?? "not said"]];
    case "check": return ["Check", words(value)];
    case "runs": return ["Times it ran", [String(value)]];
    case "ms": return ["Time", [spanText(value)]];
    case "places": return ["Where", (value ?? []).flatMap((p, i) => [i ? ", " : "",
      ...(p.member ? ["on ", peerNameNode(p.member, { class: "whole-word" })] : ["at the boss"]), ` (${spanText(p.ms)})`])
      .filter((part) => part !== "")];
    case "premium_requests": return ["Premium requests", [value == null ? "not reported" : runStatsAmount(value)]];
    case "premium_per_attempt": return ["Premium requests per attempt", [runStatsAmount(value)]];
    case "more_than": return ["Threshold", [`more than ${runStatsAmount(value)}`]];
    case "window_ms": return ["Window", [spanText(value)]];
    case "at_least": return ["Threshold", [`at least ${value}`]];
    case "at_least_ms": return ["Threshold", [`at least ${spanText(value)}`]];
    case "cap_ms": return ["Cap on one model run", [spanText(value)]];
    case "grace_ms": return ["Grace", [spanText(value)]];
    case "times": return ["Threshold", [`more than ${value} times its median`]];
    case "margin_ms": return ["And over its median by", [`at least ${spanText(value)}`]];
    case "needs_runs": return ["A median needs", [nOf(value, "earlier run")]];
    case "test_ms": return ["Tests in its shell", [spanText(value)]];
    case "model_ms": return ["Model time", [spanText(value)]];
    case "share_percent": return ["Share", [`${value}%`]];
    case "at_least_percent": return ["Threshold", [`at least ${value}%`]];
    case "busy_cpu": return ["Busy at", [`${value}% processor or more`]];
    case "busy_samples": return ["Busy samples", [String(value)]];
    case "samples": return ["Samples, one every 30 s", [String(value)]];
    case "at_least_samples": return ["Needs", [nOf(value, "sample")]];
    case "cpu_avg": return ["Processor on average", [value == null ? "not reported" : `${value}%`]];
    case "cpu_peak": return ["Processor at the most", [value == null ? "not reported" : `${value}%`]];
    case "other_tasks_peak": return ["Other tasks at the most", [String(value)]];
    case "waited_ms": return ["Waited in all", [spanText(value)]];
    case "retries": return ["Retries", [String(value)]];
    case "waits": return ["Waits, the longest first", (value ?? []).flatMap((w, i) => [i ? ", " : "",
      ...wholeWords(`step ${w.step} on `), peerNameNode(w.member, { class: "whole-word" }), ` (${spanText(w.ms)})`])
      .filter((part) => part !== "")];
    default: break;
  }
  const what = runStatsWords(key.replace(/_ms$/, ""));
  if (typeof value === "boolean") return [what, yes(value)];
  if (value == null) return [what, ["none"]];
  if (key.endsWith("_ms") && typeof value === "number") return [what, [spanText(value)]];
  if (Array.isArray(value)) return [what, words(value.map((v) => (typeof v === "object" ? JSON.stringify(v) : v)).join(", "))];
  return [what, words(typeof value === "object" ? JSON.stringify(value) : value)];
}

/** `name` (a flag's or a field's, in snake case) in words: "placed_often" is "Placed often". */
function runStatsWords(name) {
  const text = String(name ?? "").replaceAll("_", " ");
  return text.charAt(0).toLocaleUpperCase() + text.slice(1);
}

/** `text` (a flag's fix) as parts: what is between backticks as code, each word with a hyphen
 * whole. */
function runStatsCode(text) {
  return String(text ?? "").split("`").flatMap((part, i) => (i % 2 ? [el("code", {}, ...wholeWords(part))] : wholeWords(part)));
}

/** A number of premium requests: to the hundredth, without trailing zeros. */
function runStatsAmount(n) {
  return Number(n).toLocaleString(undefined, { maximumFractionDigits: 2 });
}

/** `ms` in hours, to the hundredth, as the command's tables say it. */
function runStatsHours(ms) {
  return (ms / 3_600_000).toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
}

/** Day `day` (UTC, as 2026-12-12) in words, in the browser's locale. */
function runStatsDay(day) {
  const at = Date.parse(`${day}T00:00:00Z`);
  const text = Number.isNaN(at) ? day
    : new Date(at).toLocaleDateString([], { timeZone: "UTC", weekday: "short", year: "numeric", month: "short", day: "numeric" });
  return el("time", { datetime: day, text });
}

/** A table of `rows`' tasks, each named by `name(row)` in its first column headed `head`: those
 * done and cancelled, their premium requests and their model's and checks' hours; or that the
 * runs placed none in this time. */
function runStatsCounts(rows, { caption, head, name }) {
  if (!rows.length) return el("p", { class: "empty", text: "No task of these runs was placed in this time." });
  const numbers = ["Tasks", "Done", "Cancelled", "Premium requests", "Model hours", "Check hours"];
  return el("table", { class: "run-stats-table" }, el("caption", { text: caption }),
    el("thead", {}, el("tr", {}, el("th", { scope: "col", text: head }),
      ...numbers.map((text) => el("th", { scope: "col", class: "num", text })))),
    el("tbody", {}, ...rows.map((row) => el("tr", {},
      el("th", { scope: "row" }, name(row)),
      ...[row.tasks, row.done, row.cancelled].map((n) => el("td", { class: "num", text: String(n ?? 0) })),
      row.premium_requests == null
        ? el("td", { class: "num muted", text: "not reported" })
        : el("td", { class: "num", text: runStatsAmount(row.premium_requests) }),
      el("td", { class: "num", text: runStatsHours(row.model_ms ?? 0) }),
      el("td", { class: "num", text: runStatsHours(row.checks_ms ?? 0) })))));
}

/** Opens tab `name` of Run performance (Runs, Per day or Per member), and focuses it if `focus`. */
function selectRunStatsTab(name, focus = false) {
  runStats.tab = RUN_STATS_TABS.includes(name) ? name : "runs";
  const shown = !$("#run-stats-tabs").hidden;
  for (const tab of document.querySelectorAll("#run-stats-tabs [role=tab]")) {
    const on = tab.dataset.tab === runStats.tab;
    tab.setAttribute("aria-selected", String(on));
    tab.tabIndex = on ? 0 : -1;
    $(`#${tab.getAttribute("aria-controls")}`).hidden = !(on && shown);
    if (on && focus) tab.focus();
  }
}

/** Run performance's controls: Performance under Evidence runs opens it; its form asks for the
 * runs its filters keep; its tabs open with a click, and the arrow keys, Home and End move
 * between them; closing it drops an answer still to come, and focus goes back to its opener. */
function wireRunStats() {
  $("#runs-stats-btn").addEventListener("click", (e) => openRunStats(e.currentTarget));
  onDialogReady("#run-stats-dialog", () => {
    $("#run-stats-close").addEventListener("click", () => $("#run-stats-dialog").close());
    $("#run-stats-form").addEventListener("submit", (e) => {
      e.preventDefault();
      return loadRunStats({ since: $("#run-stats-since").value.trim(), plan: $("#run-stats-plan").value.trim() });
    });
    for (const id of ["#run-stats-since", "#run-stats-plan"]) {
      $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
    }
    const tablist = $("#run-stats-tabs");
    tablist.addEventListener("click", (e) => {
      const tab = e.target.closest("[role=tab]");
      if (tab) selectRunStatsTab(tab.dataset.tab);
    });
    tablist.addEventListener("keydown", (e) => {
      const tabs = [...tablist.querySelectorAll("[role=tab]")];
      const i = tabs.findIndex((t) => t.dataset.tab === runStats.tab);
      const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
      if (next === undefined) return;
      e.preventDefault();
      selectRunStatsTab(tabs[(next + tabs.length) % tabs.length].dataset.tab, true);
    });
    $("#run-stats-dialog").addEventListener("close", () => {
      runStats.request += 1;
      runStatsBusy(false);
      const back = runStats.opener;
      runStats.opener = null;
      if (back?.isConnected && !back.hidden) back.focus({ preventScroll: true });
    });
  });
}

