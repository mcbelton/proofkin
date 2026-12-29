// Proofkin web UI: digital workers. Agents of this profile, each with its own
// key, allowlist and folders, running on this profile's sign-ins: created here,
// edited, started and stopped (with this agent, if their owner wants), and deleted.
// Uses app.js helpers: $, el, api, toast, copy, confirmDialog, avatar, providerLabel,
// ACCESS_SHORT, setAvailability, loadOps, auditItem, the Chat's and task form's, and state
// (connected peers, knowledge); menu.js's menuButton and layout.js's layoutShowComposer.
"use strict";

const workerState = {
  loaded: false,
  canOwn: false,
  profile: "",
  owner: null,
  list: [],
  signedIn: [],
  ghAccounts: [],
  folders: [],
  // By name, the workers saved with a change they read only when they start: when the process
  // that runs without it started, and whether it is being restarted.
  restarts: new Map(),
  // By takeOffKey, the folders being taken off a worker (`busy`), and why one wasn't (`error`).
  takeOffs: new Map(),
  // By worker, the end of the last change asked for of it: see inWorkersTurn.
  turns: new Map(),
};
const WORKER_PROVIDERS = ["copilot", "claude", "codex"];
const WORKER_NAME = /^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/;

/// `accounts`: also the GitHub CLI's accounts, to sign in to Copilot with (slower).
async function loadWorkers(accounts = false) {
  const request = loadWorkers.request = (loadWorkers.request ?? 0) + 1;
  const w = await api(accounts ? "/api/workers?accounts=true" : "/api/workers");
  // The dialog's account lookup can outlast a newer worker notification, but not a newer lookup.
  if (accounts && request > (loadWorkers.accountsApplied ?? 0)) {
    loadWorkers.accountsApplied = request;
    workerState.ghAccounts = w.gh_accounts ?? [];
  }
  if (request < (loadWorkers.applied ?? 0)) return;
  loadWorkers.applied = request;
  const edited = () => JSON.stringify([workerState.folders,
    workerState.list.find((x) => x.name === workerEdit?.start.name)?.folder_shares]);
  const before = edited();
  Object.assign(workerState, {
    loaded: true,
    canOwn: w.can_own,
    profile: w.profile,
    owner: w.owner,
    list: w.workers,
    signedIn: w.signed_in,
    folders: w.folders,
  });
  settleRestarts();
  renderWorkers();
  // Its folders can follow the owner's, or be changed elsewhere, while its Edit… is open.
  if (workerEdit && edited() !== before) renderEditedFolders(workerEdit.start.name);
  // Whether an agent is a digital worker gives its avatar's shape and mark: this agent's (a
  // boss's has digital workers), and the peers' and squad members' this agent owns.
  renderMeAvatar();
  if (state.me) {
    // A pending frame already draws the cards with the latest worker marks.
    if (!redraws().due.has("peers")) renderPeers();
    renderSquads();
  }
}

function workerOnline(w) {
  const peer = workerPeer(w);
  return !!peer && !peer.availability?.standby;
}

function workerPeer(w) {
  return w.id ? state.peers.find((p) => p.id === w.id) : null;
}

/// What a worker is doing, in words, and the status chip it shows with.
function workerStatus(w) {
  const availability = workerPeer(w)?.availability;
  if (availability?.standby) return ["Going offline…", "waiting"];
  const notice = availabilityNotice(availability);
  if (notice) return [notice, "waiting"];
  const online = workerOnline(w);
  switch (w.process?.state) {
    case "running": return online ? ["Online", "done"] : ["Starting…", "running"];
    case "elsewhere": return online ? ["Online, started outside this agent", "done"] : ["Running outside this agent", "waiting"];
    case "exited": return ["Stopped on its own", "failed"];
    default: return online ? ["Online", "done"] : ["Offline", "waiting"];
  }
}

function renderWorkers() {
  if (!workerState.loaded) return;
  if (deferUntilSettings(renderWorkers)) return;
  // An open menu stays put: the list redraws once it closes.
  if (deferWhileMenuOpen([$("#worker-list")], renderWorkers)) return;
  const list = $("#worker-list");
  // Drawn while it shows, else once it shows again (#2332).
  if (typeof deferWhileHidden === "function" && deferWhileHidden(list, renderWorkers)) return;
  $("#add-worker-btn").hidden = !workerState.canOwn;
  if (!workerState.canOwn) {
    list.replaceChildren(el("li", {
      class: "empty",
      text: workerState.owner
        ? `This agent is a digital worker of ${workerState.owner}; only owners create workers.`
        : "This agent can't start digital workers.",
    }));
    return;
  }
  const focused = list.contains(document.activeElement) ? document.activeElement.id : "";
  const takenFrom = focused.startsWith("worker-take-off-")
    ? document.activeElement.closest("li.worker").getAttribute("data-worker") : null;
  list.replaceChildren(...(workerState.list.length ? workerState.list.map(workerNode)
    : [el("li", { class: "empty" }, "Agents of yours that run on your sign-ins and take your tasks. ",
      el("strong", { text: "New worker" }), " creates one.")]));
  if (!focused) return;
  // A folder taken off takes its button with it: the focus goes on to the row's next one, or its
  // Edit…. The row of a deleted worker takes its focused button with it.
  const edit = takenFrom === null ? null : document.getElementById(`worker-edit-${takenFrom}`);
  (document.getElementById(focused) ?? edit?.closest("li").querySelector(".worker-unshared button")
    ?? edit ?? $("#add-worker-btn")).focus();
}

/// What worker `w`'s memory does, in words; "" for one without.
function workerMemoryText(w) {
  const { context = [], lessons, retention_days: days } = w.memory ?? {};
  return [
    context.length ? `reads ${context.join(", ")}` : null,
    lessons ? `keeps lessons in ${lessons} for ${days ?? WORKER_RETENTION} days` : null,
  ].filter(Boolean).join("; ");
}

/// The line of what worker `w` has: Work IQ, MCP servers, memory, models and squads, each part's
/// tooltip saying more. What it doesn't have is left out; null for one with none of them.
function workerHasNode(w) {
  const { context = [], lessons } = w.memory ?? {};
  const servers = new Map();
  for (const [folder, names] of Object.entries(w.mcp ?? {})) {
    for (const name of names) servers.set(name, [...(servers.get(name) ?? []), folder === "data" ? "its data folder" : folder]);
  }
  const models = Object.entries(w.models ?? {});
  const squads = w.squads ?? [];
  const topics = [context.join(", "), lessons ? "(+lessons)" : ""].filter(Boolean).join(" ");
  const parts = [
    w.workiq ? ["Work IQ", "It can read Microsoft 365 with your Work IQ sign-in"] : null,
    servers.size ? [`MCP: ${[...servers].map(([name, folders]) => `${name} (${folders.join(", ")})`).join(", ")}`,
      "The MCP servers its tasks may use, and the folders they are set for"] : null,
    topics ? [`memory: ${topics}`, `It ${workerMemoryText(w)}`] : null,
    models.length ? ["models: its own", models.map(([p, m]) => `${providerLabel(p)}: ${modelsSummary(m)}`).join("; ")] : null,
    squads.length ? [`squads: ${squads.map((s) => `#${s}`).join(", ")}`, "A task or step given to one of these squads can go to it"] : null,
  ].filter(Boolean);
  if (!parts.length) return null;
  return el("span", { class: "sub worker-has" },
    ...parts.flatMap(([text, title], i) => [...(i ? [" · "] : []), el("span", { text, title })]));
}

/// The folders worker `w` shares that its owner doesn't, each with its name and path.
function workerUnshared(w) {
  return (w.folder_shares ?? []).filter((f) => f.shared_by_owner === false);
}

function takeOffKey(name, folder) {
  return `${name}/${folder}`;
}

/// The warning that worker `w` shares `folder` and its owner doesn't, with its Take it off, in
/// the worker's row (`at`: "row") or its Edit… ("edit").
function workerUnsharedNode(w, folder, at) {
  const { busy = false, error = "" } = workerState.takeOffs.get(takeOffKey(w.name, folder.name)) ?? {};
  const text = busy ? "Taking it off…" : "Take it off";
  return el("div", { class: "note worker-unshared" },
    el("span", {}, el("strong", { text: "Warning: " }),
      `you don't share ${folder.name}: it shares it on its own (${folder.path})`),
    el("button", {
      type: "button", class: "btn small", id: `worker-take-off-${at}-${w.name}/${encodeURIComponent(folder.name)}`,
      "aria-label": `${text}: ${folder.name}, from ${w.name}`, title: `${w.name} stops sharing it. Its files stay where they are`,
      ...drawnBusy(busy), onclick: () => takeFolderOff(w.name, folder.name),
    }, text),
    error ? el("p", { class: "form-error", role: "alert", text: error }) : null);
}

/// Runs `change`, which changes worker `name` and shows the answer, once the changes of it asked
/// for before have ended: each answer is all of the worker, so a late one would bring back what a
/// later change took away.
async function inWorkersTurn(name, change) {
  const before = workerState.turns.get(name);
  const turn = before ? before.then(change) : change();
  const ended = turn.catch(() => {});
  workerState.turns.set(name, ended);
  try {
    return await turn;
  } finally {
    if (workerState.turns.get(name) === ended) workerState.turns.delete(name);
  }
}

/// Takes `folder`, which its owner doesn't share, off worker `name`: its row and its Edit… show
/// it going, then the folders the worker has now, or beside the folder why it wasn't taken off.
async function takeFolderOff(name, folder) {
  const key = takeOffKey(name, folder);
  if (workerState.takeOffs.get(key)?.busy) return;
  const show = () => {
    renderWorkers();
    renderEditedFolders(name);
  };
  workerState.takeOffs.set(key, { busy: true });
  show();
  await inWorkersTurn(name, async () => {
    let error = "";
    try {
      const route = `/api/workers/${encodeURIComponent(name)}/folders/${encodeURIComponent(folder)}`;
      keepWorkerAnswer(name, await api(route, { method: "DELETE" }));
    } catch (err) {
      error = err.message;
      // It may be off all the same (a lost reply, another tab), or shared by its owner by now.
      await loadWorkers().catch(() => {});
    }
    const worker = workerState.list.find((w) => w.name === name);
    const stays = Boolean(worker) && workerUnshared(worker).some((f) => f.name === folder);
    if (error && stays) workerState.takeOffs.set(key, { error });
    else workerState.takeOffs.delete(key);
    show();
    if (!error) toast(`Took ${folder} off ${name}. Its files stay where they are`);
    else if (!stays) toast(error, "error");
  });
}

/// Puts `worker`, as the agent answered a change to worker `name`, in the list.
function keepWorkerAnswer(name, worker) {
  workerState.list = workerState.list.map((w) => (w.name === name ? { ...w, ...worker } : w));
  // A read of the workers that began before this change would put the old one back.
  loadWorkers.applied = loadWorkers.request = (loadWorkers.request ?? 0) + 1;
}

/// The first of worker `w`'s providers that it offers now; undefined while it is offline.
function workerProvider(w) {
  return workerOnline(w) ? w.providers.find((p) => workerPeer(w).capabilities?.includes(p)) : undefined;
}

/// Worker `w`'s More… menu. Its button is found by id, as the row can be drawn again meanwhile.
function workerMoreMenu(w) {
  const id = `worker-more-${w.name}`;
  const peer = workerPeer(w);
  const cant = !w.providers.length ? "It runs no models"
    : !workerOnline(w) ? "It's offline: choose Online under Availability first"
      : !workerProvider(w) ? "It isn't offering its models now" : null;
  // As the Chat's responders are chosen (chatAskTargets).
  const cantChat = cant ?? (peer.chat_context && peer.shares?.some((s) => s.name === "data") ? null : "It doesn't answer in Chat");
  const item = (text, act, rest = {}) => ({
    text, ...rest,
    onclick: () => {
      document.getElementById(id)?.focus();
      return act(w);
    },
  });
  return menuButton({
    id, label: "More…", ariaLabel: `More… ${w.name}`,
    items: [
      item("Chat with it", chatWithWorker, { hint: cantChat ?? "Starts a new conversation with it", disabled: Boolean(cantChat) }),
      item("Give it a task", giveWorkerTask, { hint: cant ?? "Opens Run task, set to run on it", disabled: Boolean(cant) }),
      item("Open its log", openWorkerLog),
      item("Show its data folder's path", openWorkerData, { hint: "To copy it" }),
      item("Open its audit log", openWorkerAudit),
      item("Delete…", deleteWorker, { hint: "Asks you to type its name first", danger: true }),
    ],
  });
}

function workerNode(w) {
  const [text, kind] = workerStatus(w);
  const phase = w.process?.state ?? "off";
  const peer = workerPeer(w);
  const running = !!peer || phase === "running" || phase === "elsewhere";
  const runs = w.providers.length ? `Runs ${w.providers.map(providerLabel).join(", ")}` : "Runs no models";
  const where = `works in ${["its data folder", ...w.folders].join(", ")}`;
  const p = w.process ?? {};
  // Stopped on its own, it starts again after a wait: it's meant to be online, and taking
  // it offline keeps it stopped.
  const restarting = phase === "exited" && p.restart_at_ms != null;
  const release = w.release;
  const control = {
    name: w.name, key: `worker-control-${w.name}`, route: `/api/workers/${encodeURIComponent(w.name)}/control`,
    availability: peer?.availability, render: renderWorkers,
  };
  return el("li", { class: "worker", "data-worker": w.name },
    avatar({
      id: w.id, key: w.id ?? `worker:${w.name}`, kind: "worker",
      text: workerState.profile ? `digital worker of ${workerState.profile}` : undefined,
    }, workerOnline(w)),
    el("div", { class: "who" },
      el("span", { class: "worker-head" }, el("span", { class: "name", text: w.name }), el("span", { class: `tag ${kind}`, text })),
      workerOnline(w) && w.paused ? el("span", { class: "role", text: "Paused: not taking new work" }) : null,
      w.role ? el("span", { class: "role", text: w.role }) : null,
      release ? el("span", { class: "sub", text: `Runs release ${release.version} of factory agent ${release.agent}${release.state === "running" ? "" : ` (${release.state})`}` }) : null,
      el("span", { class: "sub", text: `${runs} · ${where}` }),
      workerHasNode(w),
      ...workerUnshared(w).map((f) => workerUnsharedNode(w, f, "row")),
      restarting ? el("span", { class: "sub", text: `Starts again at ${stamp(p.restart_at_ms)}, unless you take it offline` }) : null,
      phase === "exited" ? el("details", { class: "worker-log" },
        el("summary", { text: p.code === null || p.code === undefined ? "Why it stopped" : `Why it stopped (exit code ${p.code})` }),
        el("pre", { tabindex: "0", text: p.log || "Its log is empty." })) : null,
      el("div", { class: "worker-actions" },
        availabilityMenu({
          ...control, paused: peer?.load?.paused ?? w.paused,
          offline: (!running && !restarting) || peer?.availability?.standby,
          disabled: running && !peer,
          restarting: workerState.restarts?.get(w.name)?.restarting,
          refresh: () => {
            // What the owner chooses here replaces a restart under way.
            const restart = workerState.restarts?.get(w.name);
            if (restart) restart.restarting = false;
            return loadWorkers();
          },
        }),
        el("button", {
          type: "button", class: "btn small", id: `worker-edit-${w.name}`, "aria-label": `Edit… ${w.name}`,
          title: "Its role, what it runs, its folders, Work IQ and memory",
          onclick: (e) => openWorkerDialog(e, w.name),
        }, "Edit…"),
        workerMoreMenu(w),
        // A factory agent's release sets its models: its Edit… shows them.
        w.providers.length && !release ? el("button", {
          type: "button", class: "btn small", "aria-label": `Models for ${w.name}`,
          title: Object.keys(w.models ?? {}).length
            ? `Its own: ${Object.entries(w.models).map(([p, m]) => `${providerLabel(p)} ${modelsSummary(m)}`).join("; ")}`
            : "It uses your models settings",
          onclick: (e) => openModelsDialog(w.name, e.currentTarget),
        }, "Models…") : null,
        release ? el("button", {
          type: "button", class: "btn small", "aria-label": `Open factory agent ${release.agent}`,
          title: "Its releases, deployments, budgets and metrics",
          onclick: (e) => openFactoryAgent(release.agent, e.currentTarget, "deployments"),
        }, "Open agent") : null,
        el("label", { class: "check small", title: "Start it whenever this agent starts, and stop it when this agent stops" },
          el("input", { type: "checkbox", checked: w.start_with_owner || undefined, onchange: (e) => setStartWithOwner(w, e.currentTarget) }),
          el("span", { text: "Starts with this agent" }))),
      workerRestartNode(w, control)));
}

/// Under a worker that runs without a saved change: that it applies when the worker next starts,
/// with the ways to restart it (`control`: its availability, as its menu sets it).
function workerRestartNode(w, control) {
  const restart = workerState.restarts?.get(w.name);
  if (!restart) return null;
  const note = (text, ...buttons) => el("div", { class: "worker-restart" }, el("span", { text }), ...buttons);
  if (restart.restarting) {
    return note(`Restarting: ${w.name} goes offline once its work is done, then comes back online. Keep this page open until then.`);
  }
  const applies = `Your change applies when ${w.name} next starts.`;
  if (w.process?.state === "elsewhere") return note(`${applies} It runs outside this agent: restart it where it runs.`);
  const peer = workerPeer(w);
  if (!peer || peer.availability?.standby) return note(applies);
  const paused = peer.load?.paused ?? w.paused;
  const button = (id, text, choice) => el("button", {
    type: "button", class: "btn small", id: `${id}-${w.name}`, "aria-label": `${text} ${w.name}`,
    ...drawnBusy(availabilityPending.has(control.key)), onclick: () => restartWorker(w.name, control, choice),
  }, text);
  return note(paused ? `${applies} Restarting it also ends its pause.` : applies,
    button("worker-restart-idle", "Restart when idle", "offline"), button("worker-restart-now", "Restart now…", "now"));
}

/// Restarts worker `name` as its Availability menu would: offline (`choice`: once idle, or now),
/// then online once its process has ended (settleRestarts).
async function restartWorker(name, control, choice) {
  await setAvailability({
    ...control,
    refresh: () => {
      const restart = workerState.restarts.get(name);
      if (restart) restart.restarting = true;
      return loadWorkers();
    },
  }, choice);
  settleRestarts();
}

/// Ends the restarts and their offers that the workers' processes, as last read, are past: one
/// that stopped for its restart is brought back online.
function settleRestarts() {
  for (const [name, restart] of workerState.restarts) {
    const key = `worker-control-${name}`;
    // Its availability is being set: what that asks for decides, once it is.
    if (availabilityPending.has(key)) continue;
    const worker = workerState.list.find((w) => w.name === name);
    const up = ["running", "elsewhere"].includes(worker?.process?.state);
    if (up && worker.process.since_ms === restart.since) continue;
    workerState.restarts.delete(name);
    if (!worker || up || !restart.restarting) continue;
    setAvailability({
      name, key, route: `/api/workers/${encodeURIComponent(name)}/control`, render: renderWorkers, refresh: () => loadWorkers(),
    }, "online");
  }
}

async function setStartWithOwner(w, input) {
  input.disabled = true;
  try {
    await api(`/api/workers/${encodeURIComponent(w.name)}`, {
      method: "PATCH", body: JSON.stringify({ start_with_owner: input.checked }),
    });
    toast(input.checked ? `${w.name} starts with this agent` : `${w.name} no longer starts with this agent`);
  } catch (err) {
    input.checked = !input.checked;
    toast(err.message, "error");
  } finally {
    input.disabled = false;
  }
}

/// Asks, then deletes worker `w`; its More… is busy meanwhile.
async function deleteWorker(w) {
  const more = () => document.getElementById(`worker-more-${w.name}`);
  if (buttonBusy(more())) return;
  const running = w.process?.state === "running" ? "It's running, so it's stopped first. " : "";
  const release = w.release
    ? ` It runs release ${w.release.version} of factory agent ${w.release.agent}: that deployment ends (the agent and its releases stay).`
    : "";
  // Unrecoverable, and wide: its key, allowlist entry, squads and deployment go (#2672).
  const ok = await confirmDialog({
    title: `Delete digital worker ${w.name}?`,
    body: `${running}It leaves your allowlist and squads, and its profile goes: its key, its allowlist, the folders it shares and its audit log. Its data folder stays (${w.data_folder}).${release}`,
    confirm: "Delete worker",
    danger: true,
    irreversible: true,
    typed: w.name,
    focusFallback: () => more() ?? $("#add-worker-btn"),
  });
  if (!ok) return;
  const button = more();
  if (!button) {
    toast(`There is no digital worker ${w.name} any more`, "error");
    return;
  }
  // Its busy words are its name meanwhile, so what it shows is what it is called.
  const name = button.getAttribute("aria-label");
  const busy = `Deleting ${w.name}…`;
  button.setAttribute("aria-label", busy);
  try {
    await busyButton(button, busy, async () => {
      try {
        const res = await api(`/api/workers/${encodeURIComponent(w.name)}`, { method: "DELETE" });
        const left = res.squads?.length ? `; it left ${res.squads.map((s) => `#${s}`).join(", ")}` : "";
        const ended = res.deployments_ended?.length ? `; its deployment of ${res.deployments_ended.join(", ")} ended` : "";
        toast(`Deleted ${w.name}${left}${ended}`);
      } catch (err) {
        toast(err.message, "error");
      }
    });
  } finally {
    button.setAttribute("aria-label", name);
  }
}

// ---------- from a worker's More… menu ----------
/// Leaves Settings for the message box in `mode` ("chat" or "task"), shown. False, saying so,
/// while it can't change its mode.
function workerComposer(mode) {
  const tab = document.querySelector(`.segmented [data-mode="${mode}"]`);
  if (!tab || tab.disabled) {
    toast("The message box can't change now. Try again once it has sent", "error");
    return false;
  }
  if (typeof settingsRoute === "function" && settingsRoute(location.hash).open) {
    location.hash = "";
    settingsApply(location.hash, false);
  }
  if (typeof layoutShowComposer === "function") layoutShowComposer();
  tab.click();
  return true;
}

/// A new conversation in Chat that worker `w` answers.
function chatWithWorker(w) {
  const responder = `${workerPeer(w)?.id}:${workerProvider(w)}`;
  if (!chatAskTargets().has(responder)) {
    toast(`${w.name} can't answer in Chat now`, "error");
    return;
  }
  if (!workerComposer("chat")) return;
  newAskConversation();
  $("#chat-responder").value = responder;
  showChatContext();
  updateChatAudience();
  $("#chat-input").focus();
}

/// Run task, set to run on worker `w`: with the provider chosen there if it offers it.
function giveWorkerTask(w) {
  const first = workerProvider(w);
  if (!first) {
    toast(`${w.name} can't take a task now`, "error");
    return;
  }
  if (!workerComposer("task")) return;
  const peer = workerPeer(w);
  if (!peer.capabilities.includes($("#provider").value)) $("#provider").value = first;
  renderTaskOptions();
  $("#target").value = peer.id;
  renderTaskOptions();
  $("#composer-input").focus();
}

// What the dialog of a worker's log, data folder or audit log shows; null while it is closed. A
// reply for another view than this one comes too late, and is dropped.
let workerView = null;

function openWorkerView(w, title, about) {
  const dialog = prepareDialog("#worker-view-dialog");
  workerView = { name: w.name };
  $("#worker-view-h").textContent = title;
  $("#worker-view-desc").textContent = about;
  $("#worker-view-error").textContent = "";
  showWorkerView();
  if (!dialog.open) dialog.showModal();
  $("#worker-view-h").focus();
  return workerView;
}

/// Puts `nodes` in the dialog; without any, its scrolling box is no stop of the Tab key.
function showWorkerView(...nodes) {
  const body = $("#worker-view-body");
  body.replaceChildren(...nodes);
  body.hidden = !nodes.length;
}

/// The answer of `route` for `view`: null once another view shows, or when it can't be read,
/// which the dialog says.
async function readWorkerView(view, route) {
  try {
    const answer = await api(route);
    return workerView === view ? answer : null;
  } catch (err) {
    if (workerView === view) $("#worker-view-error").textContent = err.message;
    return null;
  }
}

async function openWorkerLog(w) {
  const view = openWorkerView(w, `Log of ${w.name}`, "Loading…");
  const log = await readWorkerView(view, `/api/workers/${encodeURIComponent(w.name)}/log`);
  if (workerView !== view) return;
  $("#worker-view-desc").textContent = !log ? ""
    : !log.text ? "Its log is empty: it starts when this agent starts the worker."
      : `${log.cut ? "The end of" : "All of"} ${log.file}`;
  if (!log?.text) return;
  showWorkerView(el("pre", { text: log.text }));
  // The latest lines are at its end.
  $("#worker-view-body").scrollTop = $("#worker-view-body").scrollHeight;
}

/// The page can't open a folder on the agent's computer: it says where the folder is.
function openWorkerData(w) {
  openWorkerView(w, `Data folder of ${w.name}`,
    `On the computer that ${workerState.profile || "this agent"} runs on. Copy its path to open it there.`);
  showWorkerView(
    el("p", { class: "mono worker-view-path", text: w.data_folder }),
    el("button", { type: "button", class: "btn small", onclick: () => copy(w.data_folder, "Path") }, "Copy path"));
}

async function openWorkerAudit(w) {
  const view = openWorkerView(w, `Audit log of ${w.name}`, "Loading…");
  const list = el("ul", { class: "list", "aria-labelledby": "worker-view-h" });
  let next = null;
  const read = async () => {
    $("#worker-view-error").textContent = "";
    const page = await readWorkerView(view,
      `/api/workers/${encodeURIComponent(w.name)}/audit?limit=50${next === null ? "" : `&before=${encodeURIComponent(next)}`}`);
    if (!page) return null;
    next = page.next ?? null;
    const items = page.entries.map(auditItem);
    list.append(...items);
    return { items, enabled: page.enabled };
  };
  const first = await read();
  if (workerView !== view) return;
  $("#worker-view-desc").textContent = !first ? ""
    : first.items.length ? "The tasks others ran on it and what was decided about them, newest first."
      : first.enabled === false ? "Its audit log is off." : "Nothing is in its audit log yet.";
  if (!first?.items.length) return;
  const older = next === null ? null : el("button", {
    type: "button", class: "btn small", id: "worker-view-older",
    onclick: (e) => busyButton(e.currentTarget, "Loading…", async () => {
      const page = await read();
      if (!page || next !== null) return;
      // The button goes at the log's end: the focus goes on to what it loaded.
      older.remove();
      const at = page.items[0] ?? list.lastElementChild;
      at.setAttribute("tabindex", "-1");
      at.focus();
    }),
  }, "Load older");
  showWorkerView(list, ...(older ? [older] : []));
}

// ---------- new worker, and editing one ----------
// The worker being edited, as it was when its dialog opened (`start`), and what the agent refused
// of it (`refused`: the field, what it said and why); null while the dialog makes a new one.
let workerEdit = null;

/// The values ticked in the box `selector`.
function workerPicks(selector) {
  return [...document.querySelectorAll(`${selector} input:checked`)].map((i) => i.value);
}

function renderWorkerProviders(picked = workerPicks("#worker-providers")) {
  const signedIn = new Map(workerState.signedIn.map((s) => [s.provider, s.account]));
  const checked = new Set(picked);
  // One the edited worker has stays a choice without its sign-in, so it can be taken off.
  const has = workerEdit?.start.providers ?? [];
  const providers = [...WORKER_PROVIDERS, ...has.filter((p) => !WORKER_PROVIDERS.includes(p))];
  $("#worker-providers").replaceChildren(...providers.map((p) => {
    const account = signedIn.get(p);
    const offered = Boolean(account) || has.includes(p);
    // The only provider a new worker can run is picked for you.
    const on = offered && (checked.has(p) || (!workerEdit && signedIn.size === 1));
    return el("label", { class: "check" },
      el("input", { type: "checkbox", value: p, disabled: !offered || undefined, checked: on || undefined }),
      el("span", {}, providerLabel(p), el("span", { class: "muted small", text: account ? ` · ${account}` : " · not signed in" })));
  }));
  const box = $("#worker-signin");
  box.replaceChildren();
  const more = WORKER_PROVIDERS.filter((p) => p !== "copilot" && !signedIn.has(p));
  const terminal = more.length
    ? el("span", { class: "muted small" }, `To use ${more.map(providerLabel).join(" or ")}, sign ${workerState.profile} in from a terminal: `,
      el("span", { class: "mono", text: `proofkin auth login ${more[0]} --profile ${workerState.profile}` }))
    : null;
  if (signedIn.has("copilot")) {
    if (terminal) box.append(terminal);
    return;
  }
  if (!workerState.ghAccounts.length) {
    box.append(el("p", { class: "muted small" }, "To use Copilot, sign the GitHub CLI in to an account with Copilot (",
      el("span", { class: "mono", text: "gh auth login" }), "), then open this dialog again."), terminal);
    return;
  }
  // Each host has an active account; Copilot is usually on github.com's.
  const accounts = workerState.ghAccounts;
  const preferred = accounts.find((a) => a.active && a.host === "github.com") ?? accounts.find((a) => a.active) ?? accounts[0];
  const pick = el("select", { id: "worker-gh", "aria-label": "GitHub account for Copilot" },
    ...accounts.map((a) => el("option", { value: `${a.login}@${a.host}`, selected: a === preferred || undefined, text: `${a.login}@${a.host}` })));
  const button = el("button", { "data-icon": "sign-in", type: "button", class: "btn small", onclick: (e) => signInCopilot(pick, e.currentTarget) }, "Sign in to Copilot");
  box.append(el("div", { class: "worker-signin" },
    el("span", { class: "small", text: `Sign ${workerState.profile} in to Copilot with an account of the GitHub CLI:` }),
    el("div", { class: "worker-signin-row" }, pick, button)), terminal);
}

async function signInCopilot(pick, button) {
  const [user, host] = pick.value.split("@");
  $("#worker-error").textContent = "";
  await busyButton(button, "Signing in…", async () => {
    try {
      const res = await api("/api/sign-in/copilot", { method: "POST", body: JSON.stringify({ user, host }) });
      toast(`Signed in to Copilot as ${res.account}`);
      await loadWorkers();
      renderWorkerProviders();
      $("#worker-providers input:not(:disabled)")?.focus();
    } catch (err) {
      $("#worker-error").textContent = err.message;
    }
  });
}

/// `path` in at most `max` characters: ~ for a home folder, then its first part and as many of its
/// last ones as fit, or the start and end of a last one that is too long itself.
function shortPath(path, max = 36) {
  const home = /^(?:[a-z]:\\users\\(?!public\\)[^\\]+|\/(?:home|Users)\/[^/]+|\/root)(?=[\\/]|$)/i;
  const text = path.replace(home, "~");
  if ([...text].length <= max) return text;
  const slash = text.includes("\\") ? "\\" : "/";
  const [first, ...rest] = text.split(slash);
  const start = `${first}${slash}…`;
  const parts = rest.filter(Boolean);
  let end = "";
  while (parts.length && [...`${start}${slash}${parts.at(-1)}${end}`].length <= max) end = `${slash}${parts.pop()}${end}`;
  if (end) return `${start}${end}`;
  const last = [...parts.at(-1) ?? text];
  const half = Math.floor((max - [...start].length - 2) / 2);
  return `${start}${slash}${last.slice(0, half).join("")}…${last.slice(-half).join("")}`;
}

/// One line for each folder. A shortened path's whole one is its tooltip, the checkbox's
/// description, and shown under the line while the keyboard is on the checkbox. `has`: the
/// folders the edited worker has, whether `picked` or not.
function renderWorkerFolders(picked = [], has = picked) {
  const shared = new Set(workerState.folders.map((f) => f.name));
  // A release's worker has its warnings in renderWorkerRelease: these checkboxes are hidden.
  const warned = workerEdit && !workerEdit.start.release ? workerUnshared(workerEdit.start) : [];
  const unshared = new Map(warned.map((f) => [f.name, f]));
  const choice = (name, about, whole = null) => el("div", { class: "worker-folder" },
    el("label", { class: "check" },
      el("input", { type: "checkbox", value: name, checked: picked.includes(name) || undefined, "aria-describedby": whole?.id }),
      el("span", {}, el("strong", { text: name }), ...about)),
    whole ? el("span", { class: "mono worker-folder-whole", id: whole.id, text: whole.path }) : null,
    unshared.has(name) ? workerUnsharedNode(workerEdit.start, unshared.get(name), "edit") : null);
  const choices = [
    ...workerState.folders.map((f, i) => {
      const short = shortPath(f.path);
      const cut = short !== f.path;
      return choice(f.name, [` · at most ${(ACCESS_SHORT[f.max_access] ?? f.max_access).toLowerCase()} `,
        el("span", { class: "mono", text: short, title: cut ? f.path : null, "aria-hidden": cut ? "true" : null })],
      cut ? { id: `worker-folder-path-${i}`, path: f.path } : null);
    }),
    ...has.filter((name) => !shared.has(name)).map((name) => choice(name,
      unshared.has(name) ? [] : [el("span", { class: "muted small", text: " · you no longer share it" })])),
  ];
  $("#worker-folders").replaceChildren(...(choices.length
    ? choices
    : [el("span", { class: "muted small" }, "You share no folders besides your data folder. Share one with ",
      el("span", { class: "mono", text: `proofkin share add NAME PATH --profile ${workerState.profile}` }),
      ", or link a repository under Settings › GitHub and the tracker.")]));
}

/// Shows the folders worker `name` has now in its Edit…, if that is open. What else is chosen
/// there stays: the other folders' ticks, and every other field. While it saves, they are those
/// it had, which its changes are compared with.
function renderEditedFolders(name) {
  if (workerEdit?.start.name !== name || !$("#worker-dialog").open) return;
  const now = workerEdit.saving ? workerEdit.start : workerState.list.find((w) => w.name === name);
  if (!now) return;
  const { start } = workerEdit;
  const picked = workerPicks("#worker-folders").filter((f) => now.folders.includes(f) || !start.folders.includes(f));
  const added = now.folders.filter((f) => !start.folders.includes(f) && !picked.includes(f));
  workerEdit.start = { ...start, folders: now.folders, folder_shares: now.folder_shares };
  const box = $(start.release ? "#worker-release" : "#worker-folders");
  const focused = box.contains(document.activeElement) ? document.activeElement : null;
  if (start.release) renderWorkerRelease(workerEdit.start);
  else renderWorkerFolders([...picked, ...added], now.folders);
  if (!focused) return;
  const same = focused.id ? document.getElementById(focused.id)
    : [...box.querySelectorAll("input")].find((i) => i.value === focused.value);
  (same ?? box.querySelector(".worker-unshared button") ?? box.querySelector("input, button") ?? $("#worker-folders-field")).focus();
}

/// The topics of the owner's knowledge the edited worker can read, its own (`picked`) first and
/// ticked, those that are gone too, then the lessons topic (see offerWorkerLessons).
function renderWorkerContext(picked, lessons = "") {
  // Private decisions stay the owner's: a worker's memory is refused them.
  const refused = (k) => k.name === "owner-decisions" && (k.sharing?.scope ?? "private") === "private";
  const topics = (state.knowledge ?? []).filter((k) => !refused(k)).map((k) => k.name);
  const known = new Set((state.knowledge ?? []).map((k) => k.name));
  const note = (text) => el("span", { class: "muted small", text });
  const own = (t) => t === lessons && !known.has(t);
  const choices = [...picked.filter((t) => !own(t)), ...topics.filter((t) => !picked.includes(t))].map((t) => el("label", { class: "check" },
    el("input", { type: "checkbox", value: t, checked: picked.includes(t) || undefined }),
    el("span", {}, t, state.knowledge && !known.has(t) ? note(" · not in your knowledge") : null)));
  $("#worker-context").replaceChildren(...choices,
    ...(!state.knowledge ? [note("Your knowledge couldn't be read. Open this dialog again to add topics.")]
      : choices.length ? [] : [note("You have no knowledge topics yet.")]));
  offerWorkerLessons(picked.some(own));
}

/// Offers the lessons topic as the dialog names it now among the topics the edited worker reads,
/// unless it is one of the others: the worker gets its lessons only from a topic it reads. Whether
/// it is ticked (`reads`) stays while its name changes; the other choices are left alone.
function offerWorkerLessons(reads = null) {
  if (!workerEdit) return;
  const box = $("#worker-context");
  const shown = box.querySelector("[data-worker-lessons]");
  if (reads !== null) workerEdit.readsLessons = reads;
  else if (shown) workerEdit.readsLessons = shown.querySelector("input").checked;
  shown?.remove();
  const topic = $("#worker-lessons").value.trim();
  // The agent refuses these two as topics of a worker's memory.
  if (!WORKER_NAME.test(topic) || ["all", "owner-decisions"].includes(topic)) return;
  if ([...box.querySelectorAll("input")].some((i) => i.value === topic)) return;
  box.append(el("label", { class: "check", "data-worker-lessons": true },
    el("input", { type: "checkbox", value: topic, checked: workerEdit.readsLessons || undefined }),
    el("span", {}, topic, el("span", { class: "muted small", text: " · its lessons topic" }))));
}

/// What a factory agent's release sets on worker `w`, read-only, with the way to change it.
function renderWorkerRelease(w) {
  const box = $("#worker-release");
  const release = w?.release;
  box.hidden = !release;
  if (!release) {
    box.replaceChildren();
    return;
  }
  const memory = workerMemoryText(w);
  const models = Object.entries(w.models ?? {}).map(([p, m]) => `${providerLabel(p)}: ${modelsSummary(m)}`).join("; ");
  box.replaceChildren(
    el("p", { class: "small", text: `Set by release ${release.version} of factory agent ${release.agent}: change them there.` }),
    el("dl", { class: "facts" }, ...[
      ["Role", w.role || "None"],
      ["Runs", w.providers.map(providerLabel).join(", ") || "No models"],
      ["Models", models || "Your models settings"],
      ["Folders", ["its data folder", ...w.folders].join(", ")],
      ["Memory", memory || "None"],
    ].flatMap(([k, v]) => [el("dt", { text: k }), el("dd", { text: v })])),
    ...workerUnshared(w).map((f) => workerUnsharedNode(w, f, "edit")),
    el("button", {
      type: "button", class: "btn small", "aria-label": `Open agent ${release.agent}`,
      onclick: (e) => openFactoryAgent(release.agent, e.currentTarget, "deployments"),
    }, "Open agent"));
}

// The button that opened the dialog, to focus again once it closes: New worker in Settings, the
// main page's first steps, or a worker's Edit….
let workerOpener = null;
// The days a worker keeps a lesson unless its memory says otherwise (src/factory/memory.rs).
const WORKER_RETENTION = 90;

/// Opens the dialog for a new worker or, with `name`, to edit that one.
async function openWorkerDialog(e, name = null) {
  const opener = e?.currentTarget ?? null;
  // The page reads its knowledge only once Health shows, which it may not have yet; without it,
  // the dialog says so.
  const knowledge = name !== null && !state.knowledge ? loadOps().catch(() => {}) : null;
  try {
    await loadWorkers(true);
  } catch (err) {
    toast(err.message, "error");
    return;
  }
  await knowledge;
  // Another click opened it while this one waited: what is typed there stays.
  if ($("#worker-dialog").open) return;
  const w = name === null ? null : workerState.list.find((x) => x.name === name);
  if (name !== null && !w) {
    toast(`There is no digital worker ${name} any more`, "error");
    return;
  }
  workerOpener = opener;
  workerEdit = w ? { start: w, refused: null } : null;
  prepareDialog("#worker-dialog");
  fillWorkerDialog(w);
  $("#worker-dialog").showModal();
  $(!w ? "#worker-name" : w.release ? "#worker-workiq" : "#worker-role").focus();
}

/// Sets every part of the dialog for editing worker `w`, or for a new one (null), so nothing of
/// its last opening is left.
function fillWorkerDialog(w) {
  const form = $("#worker-form");
  form.reset();
  drawFormProblems(form, []);
  $("#worker-error").textContent = "";
  $("#worker-h").textContent = w ? `Edit ${w.name}` : "New digital worker";
  $("#worker-intro").hidden = Boolean(w);
  const name = $("#worker-name");
  name.value = w?.name ?? "";
  if (w) name.setAttribute("readonly", "");
  else name.removeAttribute("readonly");
  $("#worker-name-hint").textContent = w ? "Its peer name can't change." : "Its peer name: letters, digits, '-', '_' and '.'";
  renderWorkerRelease(w);
  const deployed = Boolean(w?.release);
  for (const id of ["worker-role-field", "worker-providers-field", "worker-folders-field"]) $(`#${id}`).hidden = deployed;
  $("#worker-memory-field").hidden = !w || deployed;
  $("#worker-workiq-field").hidden = !w;
  $("#worker-role").value = w?.role ?? "";
  renderWorkerProviders(w?.providers ?? []);
  renderWorkerFolders(w?.folders ?? []);
  $("#worker-workiq").checked = Boolean(w?.workiq);
  $("#worker-lessons").value = w?.memory?.lessons ?? "";
  renderWorkerContext(w?.memory?.context ?? [], w?.memory?.lessons ?? "");
  $("#worker-retention").value = String(w?.memory?.retention_days ?? WORKER_RETENTION);
  $("#worker-start").checked = w ? Boolean(w.start_with_owner) : true;
  $("#worker-start-new").hidden = Boolean(w);
  $("#worker-start-edit").hidden = !w;
  const submit = $("#worker-submit");
  submit.textContent = w ? "Save" : "Create worker";
  submit.setAttribute("data-icon", w ? "save" : "add");
}

/// What the owner changed of the edited worker, as PATCH /api/workers/{name} takes it: only the
/// fields that differ from what it had, and none that a factory agent's release sets.
function workerChanges() {
  const { start } = workerEdit;
  const same = (a, b) => a.length === b.length && a.every((x) => b.includes(x));
  const changes = {};
  if (!start.release) {
    const role = $("#worker-role").value.trim();
    if (role !== (start.role ?? "").trim()) changes.role = role;
    const providers = workerPicks("#worker-providers");
    if (!same(providers, start.providers)) changes.providers = providers;
    const folders = workerPicks("#worker-folders");
    if (!same(folders, start.folders)) changes.folders = folders;
    const memory = {};
    const context = workerPicks("#worker-context");
    if (!same(context, start.memory?.context ?? [])) memory.context = context;
    const lessons = $("#worker-lessons").value.trim();
    if (lessons !== (start.memory?.lessons ?? "")) memory.lessons = lessons || null;
    const days = $("#worker-retention").value.trim();
    if (days !== String(start.memory?.retention_days ?? WORKER_RETENTION)) memory.retention_days = Number(days);
    if (Object.keys(memory).length) changes.memory = memory;
  }
  const workiq = $("#worker-workiq").checked;
  if (workiq !== Boolean(start.workiq)) changes.workiq = workiq;
  const starts = $("#worker-start").checked;
  if (starts !== Boolean(start.start_with_owner)) changes.start_with_owner = starts;
  return changes;
}

/// What a field of the dialog says now: its text, or what is ticked in it.
function workerFieldValue(id) {
  const field = document.getElementById(id);
  if (id === "worker-workiq") return String(field.checked);
  return field.localName === "fieldset" ? JSON.stringify(workerPicks(`#${id}`)) : field.value;
}

/// The edited worker's problems, for formReady: what can't be sent, and what the agent refused
/// until its field changes.
function workerProblems() {
  if (!workerEdit) return [];
  const { providers, memory = {} } = workerChanges();
  const { refused } = workerEdit;
  const problems = [];
  if (providers && !providers.length) problems.push({ field: "worker-providers-field", text: "Pick what it runs." });
  if (memory.lessons && !WORKER_NAME.test(memory.lessons)) {
    problems.push({ field: "worker-lessons", text: "use only letters, digits, '-', '_' and '.' (not first)" });
  }
  const days = memory.retention_days;
  if (days !== undefined && !(Number.isInteger(days) && days >= 1 && days <= 3650)) {
    problems.push({ field: "worker-retention", text: "enter a whole number from 1 to 3650" });
  }
  if (refused && workerFieldValue(refused.field) === refused.value) problems.push(refused);
  return problems;
}

/// The field that the agent's refusal `message` names first, and the rest of its words; null when
/// it names none of the dialog's.
function workerRefused(message) {
  const fields = {
    role: "worker-role",
    providers: "worker-providers-field",
    folders: "worker-folders-field",
    workiq: "worker-workiq",
    "memory.context": "worker-context-field",
    "memory.lessons": "worker-lessons",
    "memory.retention_days": "worker-retention",
  };
  const name = Object.keys(fields).find((field) => message.startsWith(`${field}: `));
  return name ? { field: fields[name], text: message.slice(name.length + 2) } : null;
}

async function saveWorker() {
  const button = $("#worker-submit");
  if (buttonBusy(button)) return;
  const dialog = $("#worker-dialog");
  const form = $("#worker-form");
  const error = $("#worker-error");
  const edit = workerEdit;
  const { name } = edit.start;
  const showing = () => workerEdit === edit && dialog.open;
  error.textContent = "";
  edit.refused = null;
  if (!formReady(form, workerProblems)) return;
  const had = edit.start.folders;
  let changes = workerChanges();
  if (!Object.keys(changes).length) {
    dialog.close();
    return;
  }
  let body = JSON.stringify(changes);
  // The fields can change while it saves: a refusal is of what they said now.
  const fields = () => Object.fromEntries(["worker-role", "worker-providers-field", "worker-folders-field", "worker-workiq",
    "worker-context-field", "worker-lessons", "worker-retention"].map((id) => [id, workerFieldValue(id)]));
  let said = fields();
  const waits = workerState.turns.has(name);
  await busyButton(button, "Saving…", () => inWorkersTurn(name, async () => {
    if (waits && showing()) {
      // What it waited for changed what the worker has, and what is left to save.
      if (!formReady(form, workerProblems)) return;
      changes = workerChanges();
      if (!Object.keys(changes).length) {
        dialog.close();
        return;
      }
      said = fields();
    } else if (waits && changes.folders) {
      const now = workerState.list.find((w) => w.name === name)?.folders ?? [];
      changes.folders = changes.folders.filter((f) => now.includes(f) || !had.includes(f));
    }
    body = JSON.stringify(changes);
    edit.saving = true;
    let answer;
    try {
      answer = await api(`/api/workers/${encodeURIComponent(name)}`, { method: "PATCH", body });
    } catch (err) {
      edit.saving = false;
      if (!showing()) {
        toast(`${name} wasn't saved: ${err.message}`, "error");
        return;
      }
      const refused = workerRefused(err.message);
      if (!refused) {
        error.textContent = err.message;
      } else {
        edit.refused = { ...refused, value: said[refused.field] };
        if (formReady(form, workerProblems)) error.textContent = "Not saved: what you chose was changed while it was saving. Save it again.";
      }
      // What changed meanwhile wasn't shown.
      renderEditedFolders(name);
      return;
    }
    const { applies_on_start: later, ...worker } = answer;
    keepWorkerAnswer(name, worker);
    const saved = workerState.list.find((w) => w.name === name) ?? { ...edit.start, ...worker };
    if (later) {
      workerState.restarts.set(name, {
        since: saved.process?.since_ms, restarting: workerState.restarts.get(name)?.restarting ?? false,
      });
    }
    renderWorkers();
    toast(later ? `Saved ${name}. It applies when ${name} next starts` : `Saved ${name}`);
    edit.saving = false;
    if (!showing()) return;
    const changedSince = JSON.stringify(workerChanges()) !== body;
    edit.start = saved;
    if (changedSince) error.textContent = "Saved, but not what you changed while it was saving. Save again to keep it.";
    else dialog.close();
  }));
}

async function submitWorker(e) {
  e.preventDefault();
  if (workerEdit) {
    await saveWorker();
    return;
  }
  const error = $("#worker-error");
  error.textContent = "";
  const name = $("#worker-name").value.trim();
  const providers = workerPicks("#worker-providers");
  const folders = workerPicks("#worker-folders");
  if (!WORKER_NAME.test(name)) {
    error.textContent = name ? "A name may only use letters, digits, '-', '_' and '.' (not first)." : "Enter a name.";
    $("#worker-name").focus();
    return;
  }
  if (!providers.length) {
    error.textContent = "Pick what it runs. Sign in to Copilot above if none is signed in.";
    ($("#worker-providers input:not(:disabled)") ?? $("#worker-gh"))?.focus();
    return;
  }
  const button = $("#worker-submit");
  if (buttonBusy(button)) return;
  await busyButton(button, "Creating…", async () => {
    try {
      const res = await api("/api/workers", {
        method: "POST",
        body: JSON.stringify({ name, role: $("#worker-role").value, providers, folders, start_with_owner: $("#worker-start").checked }),
      });
      $("#worker-dialog").close();
      if (res.error) toast(`Created ${name}, but it didn't start: ${res.error}`, "error");
      else toast(res.started ? `Created ${name}; it's starting` : `Created ${name}`);
      await loadWorkers().catch(() => {});
    } catch (err) {
      error.textContent = err.message;
      // To the field the server refused, if it's about one; else the button keeps the focus.
      const field = /name|allowlist|exists/.test(err.message) ? $("#worker-name")
        : /folder/.test(err.message) ? $("#worker-folders input")
          : /role/.test(err.message) ? $("#worker-role") : null;
      field?.focus();
    }
  });
}

whenSettingsReady(() => $("#add-worker-btn").addEventListener("click", openWorkerDialog));
onDialogReady("#worker-view-dialog", () => {
  const dialog = $("#worker-view-dialog");
  $("#worker-view-close").addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => {
    const more = document.getElementById(`worker-more-${workerView?.name}`);
    workerView = null;
    (more ?? $("#add-worker-btn"))?.focus();
  });
});
onDialogReady("#worker-dialog", () => {
  $("#worker-cancel").addEventListener("click", () => $("#worker-dialog").close());
  const dialog = $("#worker-dialog");
  // An edit is unsaved while a field differs from what the worker has; guardDialog tells for a
  // new worker.
  dialog.hasUnsavedChanges = () => (workerEdit ? Object.keys(workerChanges()).length > 0 : undefined);
  dialog.addEventListener("close", () => {
    // The list may have been drawn again since: a worker's Edit… is found by its id.
    const edited = workerEdit && document.getElementById(`worker-edit-${workerEdit.start.name}`);
    workerEdit = null;
    (workerOpener?.isConnected ? workerOpener : edited || $("#add-worker-btn"))?.focus();
  });
  $("#worker-lessons").addEventListener("input", () => offerWorkerLessons());
  $("#worker-form").addEventListener("submit", submitWorker);
});
