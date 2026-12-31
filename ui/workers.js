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
  // Whether this profile is signed in to Work IQ.
  workiq: false,
  // By name, the workers saved with a change they read only when they start: when the process
  // that runs without it started, and whether it is being restarted.
  restarts: new Map(),
  // By takeOffKey, the folders being taken off a worker (`busy`), and why one wasn't (`error`).
  takeOffs: new Map(),
  // By worker, the end of the last change asked for of it: see inWorkersTurn.
  turns: new Map(),
};
const WORKER_PROVIDERS = ["copilot", "claude", "codex"];
// Work IQ's tools that change Microsoft 365: a folder's offer lists them among the server's others.
const WORKIQ_CHANGE_TOOLS = ["create_entity", "update_entity", "delete_entity", "do_action"];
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
    workiq: Boolean(w.workiq),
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
  const takenFrom = /^worker-(?:take-off|share)-/.test(focused)
    ? document.activeElement.closest("li.worker").getAttribute("data-worker") : null;
  list.replaceChildren(...(workerState.list.length ? workerState.list.map(workerNode)
    : [el("li", { class: "empty" }, "Agents of yours that run on your sign-ins and take your tasks. ",
      el("strong", { text: "New worker" }), " creates one.")]));
  if (!focused) return;
  // The same button drawn again: the page stays where it is, though the button is partly out of view.
  const again = document.getElementById(focused);
  if (again) {
    again.focus({ preventScroll: true });
    return;
  }
  // A folder taken off takes its button with it: the focus goes on to the row's next one, or its
  // Edit…. The row of a deleted worker takes its focused button with it.
  const edit = takenFrom === null ? null : document.getElementById(`worker-edit-${takenFrom}`);
  (edit?.closest("li").querySelector(".worker-unshared button") ?? edit ?? $("#add-worker-btn")).focus();
}

/// What worker `w`'s memory does, in words; "" for one without.
function workerMemoryText(w) {
  const { context = [], lessons, retention_days: days } = w.memory ?? {};
  return [
    context.length ? `reads ${context.join(", ")}` : null,
    lessons ? `keeps lessons in ${lessons} for ${days ?? WORKER_RETENTION} days` : null,
  ].filter(Boolean).join("; ");
}

/// What worker `w` has of `server` in `folder` that its owner's folder doesn't offer now, in words
/// (`mcp_gone`); "" when that is nothing.
function workerServerGone(w, folder, server) {
  const gone = w.mcp_gone?.find((g) => g.folder === folder && g.server === server);
  if (!gone) return "";
  // Without changes, the tools that make them go too.
  const tools = gone.tools.filter((tool) => !(gone.changes && WORKIQ_CHANGE_TOOLS.includes(tool)));
  const what = gone.all ? [] : [...tools, ...(gone.changes ? ["changes"] : [])];
  return `${what.length ? `${what.join(" and ")} ` : ""}not offered now`;
}

/// Worker `w`'s MCP servers, each with the folders it is set for and what of it those don't offer
/// now; "" for one without.
function workerServersText(w) {
  const servers = new Map();
  for (const { folder, server } of w.mcp ?? []) {
    const gone = workerServerGone(w, folder, server);
    const where = folder === "data" ? "its data folder" : folder;
    servers.set(server, [...(servers.get(server) ?? []), gone ? `${where}: ${gone}` : where]);
  }
  return [...servers].map(([name, folders]) => `${name} (${folders.join(", ")})`).join(", ");
}

/// The skills picked for worker `w`, with those its owner has deleted, or made private, since
/// (`skills_gone`).
function workerSkills(w) {
  return [...new Set([...(w?.skills ?? []), ...(w?.skills_gone ?? [])])];
}

/// Those skills in words, saying which it no longer follows; "" for a worker without.
function workerSkillsText(w) {
  return workerSkills(w).map((s) => (w.skills_gone?.includes(s) ? `${s} (deleted or private)` : s)).join(", ");
}

/// The line of what worker `w` has: Work IQ, MCP servers, skills, memory, models and squads, each
/// part's tooltip saying more. What it doesn't have is left out; null for one with none of them.
function workerHasNode(w) {
  const { context = [], lessons } = w.memory ?? {};
  const servers = workerServersText(w);
  const skills = workerSkillsText(w);
  const gone = w.skills_gone ?? [];
  const models = Object.entries(w.models ?? {});
  const squads = w.squads ?? [];
  const topics = [context.join(", "), lessons ? "(+lessons)" : ""].filter(Boolean).join(" ");
  const parts = [
    w.workiq ? ["Work IQ", "It can read Microsoft 365 with your Work IQ sign-in"] : null,
    servers ? [`MCP: ${servers}`, `The MCP servers its tasks may use, and the folders they are set for${w.mcp_gone?.length
      ? ". Its tasks go without what your folders don't offer now" : ""}`] : null,
    skills ? [`skills: ${skills}`, gone.length
      ? `The skills it follows in its tasks. You deleted ${gone.join(", ")} or made ${gone.length === 1 ? "it" : "them"} private, so it no longer follows ${gone.length === 1 ? "it" : "them"}`
      : "The skills it follows in its tasks"] : null,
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

/// Worker `w`'s MCP servers in `folder`, which its owner doesn't share, in words: each with its
/// tools and what of it isn't offered now or, when its tasks go without all of it, that it isn't
/// offered and `why`; "" for none.
function workerFolderServersText(w, folder, why) {
  return (w.mcp ?? []).filter((s) => s.folder === folder).map(({ server, tools, changes }) => {
    const gone = w.mcp_gone?.find((g) => g.folder === folder && g.server === server);
    if (gone?.all) return `${server}: not offered (${why})`;
    const has = tools?.length ? tools.filter((tool) => !gone?.tools.includes(tool)).join(", ") : "every tool it has";
    const may = changes && !gone?.changes ? ", and it may make changes" : "";
    return `${server} (${has}${may}${gone ? `; ${workerServerGone(w, folder, server)}` : ""})`;
  }).join("; ");
}

/// That only worker `w` shares `folder`, and what that means, with Take it off and Share it as
/// yours…, in the worker's row (`at`: "row") or its Edit… ("edit"). It has no checkbox: Save
/// keeps the folder and its MCP servers, which its Edit… lists.
function workerUnsharedNode(w, folder, at) {
  const { busy = false, error = "" } = workerState.takeOffs.get(takeOffKey(w.name, folder.name)) ?? {};
  const text = busy ? "Taking it off…" : "Take it off";
  const id = (action) => `worker-${action}-${at}-${w.name}/${encodeURIComponent(folder.name)}`;
  const short = shortPath(folder.path);
  const cut = short !== folder.path;
  const other = workerState.folders.some((f) => f.name === folder.name);
  const servers = workerFolderServersText(w, folder.name, `you don't share ${other ? "this folder" : folder.name}`);
  return el("div", { class: "note worker-unshared" },
    el("p", { class: "worker-unshared-what" }, el("strong", { text: `Only ${w.name} shares ${folder.name}` }), " ",
      el("span", { class: "mono", text: short, title: folder.path, "aria-hidden": cut ? "true" : null }),
      cut ? el("span", { class: "visually-hidden", text: folder.path }) : null),
    el("p", { class: "worker-unshared-why" }, `${other ? `Your ${folder.name} is another folder` : "It isn't one of your shared folders"}: ${w.name} can still use the files here, with its own access, and changes to your folders don't reach it.`),
    at === "edit" && !w.release ? el("p", { class: "worker-unshared-servers" },
      `${servers ? `MCP servers here: ${servers}` : "No MCP servers here"}. Save keeps the folder and its servers as they are.`) : null,
    el("div", { class: "worker-unshared-actions" },
      el("button", {
        type: "button", class: "btn small", id: id("take-off"),
        "aria-label": `${text}: ${folder.name}, from ${w.name}`, title: `${w.name} stops sharing it. Its files stay where they are`,
        ...drawnBusy(busy), onclick: () => takeFolderOff(w.name, folder.name),
      }, text),
      el("button", {
        type: "button", class: "btn small", id: id("share"), "aria-label": `Share it as yours…: ${folder.name}, from ${w.name}`,
        title: "Opens the form that shares a folder, filled in. Nothing is shared until you confirm there",
        disabled: busy || undefined, onclick: () => shareWorkerFolder(w.name, folder, at),
      }, "Share it as yours…")),
    error ? el("p", { class: "form-error", role: "alert", text: error }) : null);
}

/// Opens the form that shares a folder (Get started's), filled in with `folder`, which only worker
/// `name` shares. Its Edit… closes first, as its Cancel does: with changes not saved it asks, and
/// kept open, it stays and no form opens.
function shareWorkerFolder(name, folder, at) {
  const share = () => startShareFolder(folder, name);
  if (at === "row") {
    share();
    return;
  }
  const dialog = $("#worker-dialog");
  dialog.addEventListener("close", share, { once: true });
  $("#worker-cancel").click();
  if (!dialog.open) return;
  const asked = $("#confirm-dialog");
  asked.addEventListener("close", () => {
    if (asked.returnValue !== "ok") dialog.removeEventListener("close", share);
  }, { once: true });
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
          title: "Its role, what it runs, its folders, MCP servers, Work IQ, skills and memory",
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
// The worker being edited, as it was when its dialog opened (`start`), its MCP servers as the
// dialog showed them then (`given`: its folders' offers can change while it is open), and what the
// agent refused of it (`refused`: the field, what it said and why); null while the dialog makes a
// new one.
let workerEdit = null;
// What the agent refused of the new worker the dialog makes, as `workerEdit.refused`.
const workerNew = { refused: null };

/// The values ticked in the box `selector`.
function workerPicks(selector) {
  return [...document.querySelectorAll(`${selector} input:checked`)].map((i) => i.value);
}

/// The folders only the edited worker shares: they have no checkbox, and are kept.
function workerKeptFolders() {
  return [...document.querySelectorAll("#worker-folders [data-worker-kept]")].map((n) => n.getAttribute("data-worker-kept"));
}

/// The folders ticked, without the servers and tools ticked under them, and those kept.
function workerFolderPicks() {
  const ticked = [...document.querySelectorAll("#worker-folders input[data-worker-folder]:checked")].map((i) => i.value);
  return [...ticked, ...workerKeptFolders()];
}

/// The MCP servers of the folders kept, as the worker has them.
function workerKeptServers() {
  const kept = workerKeptFolders();
  return kept.length ? workerEdit.given.filter(({ folder }) => kept.includes(folder)) : [];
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
      el("span", { class: "mono" }, ...wholeWords(`proofkin auth login ${more[0]} --profile ${workerState.profile}`)))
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
/// folders the edited worker has, whether `picked` or not. Under a ticked folder come the MCP
/// servers it offers, with those of `given` (see workerGiven) ticked. A folder only the worker
/// shares has no checkbox (see workerUnsharedNode), nor has the owner's own of its name: the worker
/// can't have both.
function renderWorkerFolders(picked = [], given = [], has = picked) {
  const shared = new Set(workerState.folders.map((f) => f.name));
  // A release's worker has its warnings in renderWorkerRelease: these checkboxes are hidden.
  const unshared = workerEdit && !workerEdit.start.release ? workerUnshared(workerEdit.start) : [];
  const kept = (name) => unshared.some((f) => f.name === name);
  let count = 0;
  const choice = (name, about, whole = null) => {
    const servers = el("fieldset", { class: "worker-mcp", id: `worker-mcp-${count++}`, "data-worker-mcp": name, tabindex: "-1" });
    renderWorkerServers(servers, picked.includes(name), given);
    return [
      el("div", { class: "worker-folder" },
        el("label", { class: "check" },
          el("input", {
            type: "checkbox", value: name, "data-worker-folder": "", checked: picked.includes(name) || undefined, "aria-describedby": whole?.id,
            // A folder taken off takes its servers with it.
            onchange: (e) => renderWorkerServers(servers, e.currentTarget.checked, []),
          }),
          el("span", {}, el("strong", { text: name }), ...about)),
        whole ? el("span", { class: "mono worker-folder-whole", id: whole.id, text: whole.path }) : null),
      servers,
    ];
  };
  const choices = [
    ...workerState.folders.filter((f) => !kept(f.name)).map((f, i) => {
      const short = shortPath(f.path);
      const cut = short !== f.path;
      return choice(f.name, [` · at most ${(ACCESS_SHORT[f.max_access] ?? f.max_access).toLowerCase()} `,
        el("span", { class: "mono", text: short, title: cut ? f.path : null, "aria-hidden": cut ? "true" : null })],
      cut ? { id: `worker-folder-path-${i}`, path: f.path } : null);
    }),
    ...has.filter((name) => !shared.has(name) && !kept(name)).map((name) => choice(name,
      [el("span", { class: "muted small", text: " · you no longer share it" })])),
    ...unshared.map((f) => [el("div", { class: "worker-folder", "data-worker-kept": f.name },
      workerUnsharedNode(workerEdit.start, f, "edit"))]),
  ];
  $("#worker-folders").replaceChildren(...(choices.length
    ? choices.flat()
    : [el("span", { class: "muted small" }, "You share no folders besides your data folder. Share one with ",
      el("span", { class: "mono", text: `proofkin share add NAME PATH --profile ${workerState.profile}` }),
      ", or link a repository under Settings › GitHub and the tracker.")]));
}

/// Shows the folders worker `name` has now in its Edit…, if that is open. What else is chosen
/// there stays: the other folders' ticks, their servers and every other field. While it saves,
/// they are those it had, which its changes are compared with.
function renderEditedFolders(name) {
  if (workerEdit?.start.name !== name || !$("#worker-dialog").open) return;
  const now = workerEdit.saving ? workerEdit.start : workerState.list.find((w) => w.name === name);
  if (!now) return;
  const { start } = workerEdit;
  workerEdit.start = { ...start, folders: now.folders, folder_shares: now.folder_shares, mcp: now.mcp, mcp_gone: now.mcp_gone };
  const box = $(start.release ? "#worker-release" : "#worker-folders");
  const focused = box.contains(document.activeElement) ? document.activeElement : null;
  if (start.release) renderWorkerRelease(workerEdit.start);
  else {
    const picked = workerFolderPicks().filter((f) => now.folders.includes(f) || !start.folders.includes(f));
    const added = now.folders.filter((f) => !start.folders.includes(f) && !picked.includes(f));
    const given = workerGiven(now).filter(({ folder }) => added.includes(folder));
    workerEdit.given = [...workerEdit.given.filter(({ folder }) => now.folders.includes(folder)), ...given];
    renderWorkerFolders([...picked, ...added], [...workerServerPicks(), ...given], now.folders);
  }
  if (!focused) return;
  const same = focused.id ? document.getElementById(focused.id)
    : [...box.querySelectorAll("input")].find((i) => i.value === focused.value);
  (same ?? box.querySelector(".worker-unshared button") ?? box.querySelector("input, button") ?? $("#worker-folders-field")).focus();
}

/// The MCP servers that `folder` offers (GET /api/workers).
function workerOffers(folder) {
  return workerState.folders.find((f) => f.name === folder)?.mcp ?? [];
}

/// The tools the server `offer` is known to have: those for reading (every tool of a server that
/// isn't Work IQ's), and Work IQ's that change Microsoft 365.
function workerOfferTools(offer) {
  const changing = (tool) => Boolean(offer?.workiq) && WORKIQ_CHANGE_TOOLS.includes(tool);
  const tools = offer?.tools ?? [];
  return { reads: tools.filter((t) => !changing(t)), changes: tools.filter(changing) };
}

/// Worker `w`'s MCP servers as the dialog sends them: one that has every tool names those its
/// folder's offer knows and those it has stopped offering. Those of its data folder aren't set
/// here.
function workerGiven(w) {
  return (w?.mcp ?? []).filter(({ folder }) => folder !== "data").map(({ folder, server, tools, changes = false }) => {
    const known = workerOfferTools(workerOffers(folder).find((o) => o.server === server));
    const gone = w.mcp_gone?.find((g) => g.folder === folder && g.server === server)?.tools ?? [];
    const named = tools ?? [...known.reads, ...(changes ? known.changes : []), ...gone];
    return { folder, server, ...(named.length ? { tools: named } : {}), changes };
  });
}

/// Draws in `box` the MCP servers its folder offers, with those of `given` ticked; nothing while
/// the folder isn't `picked`. One of `given` that isn't offered now shows too, to be taken off.
function renderWorkerServers(box, picked, given) {
  box.hidden = !picked;
  if (!picked) {
    box.replaceChildren();
    return;
  }
  const folder = box.getAttribute("data-worker-mcp");
  const has = given.filter((g) => g.folder === folder);
  const offers = workerOffers(folder);
  const servers = [...offers,
    ...has.filter((g) => !offers.some((o) => o.server === g.server)).map(({ server }) => ({ server, gone: true }))];
  box.replaceChildren(...(servers.length
    ? [el("legend", { text: `MCP servers in ${folder}` }),
      ...servers.map((offer) => workerServerNode(offer, has.find((g) => g.server === offer.server)))]
    : [el("legend", { class: "muted small", text: `${folder} offers no MCP servers` })]));
}

/// The choice of the server `offer`, with its tools and, where its folder offers them, Work IQ's
/// changes; `has`: what the worker has of it. The server stays ticked while any of its tools is.
function workerServerNode(offer, has) {
  const known = workerOfferTools(offer);
  const own = (has?.tools ?? []).filter((t) => !known.reads.includes(t) && !known.changes.includes(t));
  // Only Work IQ's server has changes, also one that isn't offered now.
  const kept = workerOfferTools({ workiq: offer.workiq || has?.changes, tools: own });
  const reads = [...known.reads, ...kept.reads];
  const changing = [...known.changes, ...kept.changes];
  // A server listed with no tools offers every one it has.
  const ownGone = !offer.gone && offer.tools.length > 0;
  const changesGone = !offer.gone && !offer.changes && Boolean(has?.changes);
  const cant = Boolean(offer.workiq) && !workerState.workiq && !has;
  const note = offer.gone ? "not offered now"
    : cant ? "Work IQ, needs your Work IQ sign-in"
      : offer.workiq ? "Work IQ, for reading Microsoft 365"
        : reads.length ? "" : "every tool it has";
  const box = (attrs, on, onchange) => el("input", {
    type: "checkbox", ...attrs, checked: Boolean(on) || undefined, disabled: cant || undefined, onchange,
  });
  const chips = (label, tools, onchange) => el("div", { class: "mcp-options", role: "group", "aria-label": label },
    ...tools.map((tool) => el("label", { class: "mcp-chip" },
      box({ value: tool, "data-mcp-tool": "" }, has?.tools?.includes(tool), onchange),
      el("span", { text: ownGone && own.includes(tool) ? `${tool} (not offered now)` : tool }))));
  const inputs = (node) => [...node?.querySelectorAll("input") ?? []];
  const anyTicked = (list) => list.some((i) => i.checked);
  const tick = (list, on) => {
    for (const i of list) i.checked = on;
  };

  const server = box({ value: offer.server, "data-mcp-server": "" }, has, () => {
    tick(readInputs, server.checked);
    if (!server.checked) setChanges(false);
    bringSignIn();
  });
  const readChips = reads.length ? chips(`Tools of ${offer.server}`, reads, () => {
    server.checked = anyTicked(readInputs) || Boolean(changes?.checked);
    bringSignIn();
  }) : null;
  const readInputs = inputs(readChips);

  // Making changes is a choice of its own, which ticking the server never makes.
  const offersChanges = has?.changes || (offer.changes && known.changes.length > 0);
  const changes = offersChanges ? box({ "data-mcp-changes": "" }, has?.changes, () => {
    setChanges(changes.checked);
    if (!changes.checked) server.checked = anyTicked(readInputs);
    else if (!server.checked) {
      server.checked = true;
      tick(readInputs, true);
    }
    bringSignIn();
  }) : null;
  const changeChips = changes && changing.length ? el("div", { "data-worker-changes": "", hidden: !has?.changes },
    chips(`Tools of ${offer.server} that make changes`, changing, () => {
      if (!anyTicked(changeInputs)) setChanges(false);
      server.checked = anyTicked(readInputs) || changes.checked;
    })) : null;
  const changeInputs = inputs(changeChips);
  function setChanges(on) {
    if (!changes) return;
    changes.checked = on;
    tick(changeInputs, on);
    if (changeChips) changeChips.hidden = !on;
  }

  // Work IQ's server reads with the sign-in, so it brings that choice, and says so.
  const said = offer.workiq ? el("p", { class: "muted small", role: "status" }) : null;
  function bringSignIn() {
    if (!said) return;
    const signIn = $("#worker-workiq");
    if (!server.checked) said.textContent = "";
    else if (!signIn.checked) {
      signIn.checked = true;
      said.textContent = "“Uses your Work IQ sign-in”, above, is ticked too: this server needs it.";
    }
  }
  return el("div", { class: "worker-server", "data-worker-server": offer.server },
    el("label", { class: "check" }, server,
      el("span", {}, el("strong", { text: offer.server }), note ? el("span", { class: "muted small", text: ` · ${note}` }) : null)),
    said,
    readChips,
    changes ? el("label", { class: "check" }, changes, el("span", {}, "It may also make changes in Microsoft 365 ",
      el("span", { class: "muted small", text: changesGone ? "(not offered now)" : "(each change still needs your sign-off)" }))) : null,
    changeChips);
}

/// The MCP servers ticked in the dialog, and those of the folders kept, as the API takes them.
function workerServerPicks() {
  const ticked = [...document.querySelectorAll("#worker-folders [data-worker-server]")]
    .filter((node) => node.querySelector("input[data-mcp-server]").checked)
    .map((node) => {
      const tools = [...node.querySelectorAll("input[data-mcp-tool]:checked")].map((i) => i.value);
      return {
        folder: node.closest("[data-worker-mcp]").getAttribute("data-worker-mcp"),
        server: node.getAttribute("data-worker-server"),
        // With none known, it is given every tool the server has.
        ...(tools.length ? { tools } : {}),
        changes: Boolean(node.querySelector("input[data-mcp-changes]")?.checked),
      };
    });
  return [...ticked, ...workerKeptServers()];
}

/// Says that saving other servers takes off those of worker `w`'s data folder, which the dialog
/// can't set: the agent puts the ones sent in place of all it has.
function renderWorkerDataServers(w) {
  const names = (w?.mcp ?? []).filter(({ folder }) => folder === "data").map(({ server }) => server);
  const note = $("#worker-data-servers");
  note.hidden = !names.length;
  note.textContent = names.length
    ? `Its data folder has ${names.join(", ")} too, which you can't set here: saving a change to the MCP servers above takes ${names.length === 1 ? "it" : "them"} off.`
    : "";
}

/// Offers Work IQ while this profile is signed in to it, else says how to sign in. A worker `w`
/// that uses it keeps the choice, so that it can be taken off.
function renderWorkerWorkiq(w) {
  $("#worker-workiq").checked = Boolean(w?.workiq);
  const offered = workerState.workiq || Boolean(w?.workiq);
  $("#worker-workiq-choice").hidden = !offered;
  $("#worker-workiq-hint").hidden = !offered;
  const signIn = $("#worker-workiq-signin");
  signIn.hidden = workerState.workiq;
  signIn.replaceChildren(...(workerState.workiq ? [] : [
    `${workerState.profile} isn't signed in to Work IQ. To let its workers read Microsoft 365, sign in on the Work IQ card in Settings, or from a terminal: `,
    el("span", { class: "mono", text: `proofkin auth login workiq --profile ${workerState.profile}` }),
  ]));
}

/// The role as one line of text, as it is kept: each line break typed or pasted is a space.
function workerRoleText(text) {
  return (text ?? "").replace(/\r\n|\r|\n/g, " ");
}

/// Says how long the role is, and gives it the lines its text takes.
function drawWorkerRole() {
  const role = $("#worker-role");
  $("#worker-role-count").textContent = `${role.value.length} of 200 characters`;
  sizeChatQuestion(role);
}

/// Shows the skills the filter's words are in, by name or description. The others are only hidden:
/// what is ticked there stays ticked, and is saved.
function filterWorkerSkills() {
  const typed = $("#worker-skills-filter").value.trim();
  const terms = typed.toLowerCase().split(/\s+/).filter(Boolean);
  for (const row of $("#worker-skills").querySelectorAll("label")) {
    const text = row.textContent.toLowerCase();
    row.hidden = !terms.every((term) => text.includes(term));
  }
  countWorkerSkills();
}

/// Says how many skills are ticked and, while the filter hides some, how many show.
function countWorkerSkills() {
  const rows = [...$("#worker-skills").querySelectorAll("label")];
  const ticked = rows.filter((row) => row.querySelector("input").checked).length;
  const shown = rows.filter((row) => !row.hidden).length;
  const typed = $("#worker-skills-filter").value.trim();
  $("#worker-skill-count").textContent = `${ticked} of ${rows.length} ticked${!typed ? ""
    : shown ? ` · ${shown} shown` : ` · No skill matches “${typed}”`}`;
}

/// The owner's skills (null when they couldn't be read), with those of worker `w` ticked and first.
/// They keep their places while they are ticked and unticked, so the focus does too. One it
/// has that isn't there any more shows too, so that it can be taken off, and one made private since
/// says so, as it isn't followed.
function renderWorkerSkills(w, skills) {
  const picked = workerSkills(w);
  const known = new Set((skills ?? []).map((s) => s.name));
  const gone = (name) => Boolean(w?.skills_gone?.includes(name));
  const missing = (name) => (gone(name) ? (skills ? " (deleted)" : " (deleted or private)") : skills ? " (not here)" : "");
  const choices = [
    ...(skills ?? []).map((s) => ({ name: s.name, label: gone(s.name) ? `${s.name} (private)` : s.name, about: s.description })),
    ...picked.filter((name) => !known.has(name)).map((name) => ({ name, label: `${name}${missing(name)}` })),
  ];
  choices.sort((a, b) => Number(picked.includes(b.name)) - Number(picked.includes(a.name)));
  const note = (text) => el("span", { class: "muted small", text });
  $("#worker-skills").replaceChildren(
    ...choices.map(({ name, label, about }) => el("label", { class: "check" },
      el("input", { type: "checkbox", value: name, checked: picked.includes(name) || undefined }),
      el("span", {}, el("strong", { text: label }), about ? " " : null, about ? note(about) : null))),
    ...(!skills ? [note("Your skills couldn't be read. Open this dialog again to pick from them.")]
      : choices.length ? [] : [note("None here yet.")]));
  $("#worker-skills-find").hidden = !choices.length;
  $("#worker-skills-filter").value = "";
  filterWorkerSkills();
}

/// The factory's agents (null when they couldn't be read): one with an active release goes to its
/// Deploy, which opens over this dialog, and any other says where it stands. Only New worker has
/// them, as a Deploy makes a worker of its own.
function renderWorkerAgents(agents) {
  $("#worker-agents-hint").textContent = "Deploy makes a new worker named after the agent, with what its release sets.";
  const about = (a) => {
    if (!a.active_version) return factoryStatus(a).text;
    const same = workerState.list.find((x) => x.name === a.name);
    const then = !same ? ""
      : same.release?.agent === a.name ? ` · Your worker ${a.name} runs this agent: Deploy updates it`
        : ` · You have another worker named ${a.name}: Deploy is refused until you delete it`;
    return `Release ${a.active_version}${then}`;
  };
  const shown = (agents ?? []).filter((a) => a.state !== "retired");
  const note = (text) => el("li", { class: "muted small", text });
  $("#worker-agents").replaceChildren(...(!agents ? [note("Your factory agents couldn't be read. Open this dialog again to see them.")]
    : !agents.length ? [note("You have no factory agents yet: make one in Agent factory.")]
      : !shown.length ? [note("You have no factory agents to deploy.")]
        : shown.map((a) => el("li", { "data-agent": a.name },
          el("span", {}, el("strong", { text: a.name }), " ", el("span", { class: "muted small worker-agent-about", text: about(a) })),
          a.active_version ? el("button", {
            type: "button", class: "btn small", "aria-label": `Deploy… ${a.name}`,
            onclick: (e) => openFactoryAgent(a.name, e.currentTarget, "deployments"),
          }, "Deploy…") : null))));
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
      ["MCP servers", workerServersText(w) || "None"],
      ...(workerSkills(w).length ? [["Skills", workerSkillsText(w)]] : []),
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
  // Null when they can't be read, which the dialog says too.
  const skills = readSkills().then((res) => res.skills ?? null).catch(() => null);
  const agents = name === null ? api("/api/factory/agents").then((res) => res.agents ?? null).catch(() => null) : null;
  try {
    await loadWorkers(true);
  } catch (err) {
    toast(err.message, "error");
    return;
  }
  await knowledge;
  const choices = { skills: await skills, agents: await agents };
  // Another click opened it while this one waited: what is typed there stays.
  if ($("#worker-dialog").open) return;
  const w = name === null ? null : workerState.list.find((x) => x.name === name);
  if (name !== null && !w) {
    toast(`There is no digital worker ${name} any more`, "error");
    return;
  }
  workerOpener = opener;
  workerEdit = w ? { start: w, given: workerGiven(w), refused: null } : null;
  prepareDialog("#worker-dialog");
  fillWorkerDialog(w, choices);
  $("#worker-dialog").showModal();
  // Sized only once it shows; and where its last opening was scrolled to isn't kept.
  drawWorkerRole();
  for (const part of ["#worker-body", "#worker-skills"]) $(part).scrollTop = 0;
  const first = !w ? "#worker-name" : !w.release ? "#worker-role" : $("#worker-workiq-choice").hidden ? "#worker-start" : "#worker-workiq";
  $(first).focus();
}

/// Sets every part of the dialog for editing worker `w`, or for a new one (null), so nothing of
/// its last opening is left. `skills` and `agents` are the owner's to pick from.
function fillWorkerDialog(w, { skills, agents }) {
  const form = $("#worker-form");
  form.reset();
  workerNew.refused = null;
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
  for (const id of ["worker-role-field", "worker-providers-field", "worker-folders-field", "worker-skills-field"]) $(`#${id}`).hidden = deployed;
  const remembers = Boolean(w) && (workerMemoryText(w) !== "" || (w.memory?.retention_days ?? WORKER_RETENTION) !== WORKER_RETENTION);
  $("#worker-memory-field").hidden = deployed || !remembers;
  $("#worker-memory-none").hidden = !w || deployed || remembers;
  $("#worker-agents-field").hidden = Boolean(w);
  $("#worker-role").value = workerRoleText(w?.role);
  renderWorkerProviders(w?.providers ?? []);
  renderWorkerFolders(w?.folders ?? [], workerGiven(w));
  renderWorkerDataServers(w);
  renderWorkerWorkiq(w);
  renderWorkerSkills(w, skills);
  if (!w) renderWorkerAgents(agents);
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
    const role = workerRoleText($("#worker-role").value).trim();
    if (role !== workerRoleText(start.role).trim()) changes.role = role;
    const providers = workerPicks("#worker-providers");
    if (!same(providers, start.providers)) changes.providers = providers;
    const folders = workerFolderPicks();
    if (!same(folders, start.folders)) changes.folders = folders;
    // The servers of a folder taken off go with it: they are no change of their own.
    const had = workerEdit.given.filter(({ folder }) => folders.includes(folder));
    const mcp = workerServerPicks();
    const keys = (servers) => servers.map((s) => JSON.stringify([s.folder, s.server, [...s.tools ?? []].sort(), s.changes]));
    if (!same(keys(mcp), keys(had))) changes.mcp = mcp;
    const skills = workerPicks("#worker-skills");
    if (!same(skills, workerSkills(start))) changes.skills = skills;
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

/// What a field of the dialog says now: its text, or what is ticked in it. The folders and the
/// servers under them are one, as a refusal of either can be put right in the other.
function workerFieldValue(id) {
  if (id === "worker-folders-field" || id.startsWith("worker-mcp-")) return JSON.stringify([workerFolderPicks(), workerServerPicks()]);
  const field = document.getElementById(id);
  if (id === "worker-workiq") return String(field.checked);
  return field.localName === "fieldset" ? JSON.stringify(workerPicks(`#${id}`)) : field.value;
}

/// What each field the agent can refuse says now, to tell later whether a refusal still holds.
function workerSaid() {
  const said = Object.fromEntries(["worker-role", "worker-providers-field", "worker-folders-field", "worker-workiq", "worker-skills-field",
    "worker-context-field", "worker-lessons", "worker-retention"].map((id) => [id, workerFieldValue(id)]));
  return (id) => said[id.startsWith("worker-mcp-") ? "worker-folders-field" : id];
}

/// The problem of a Work IQ server that is ticked without the sign-in it reads with; null without
/// one.
function workerSignInProblem() {
  if ($("#worker-workiq").checked) return null;
  const needs = workerServerPicks().find((s) => workerOffers(s.folder).some((o) => o.server === s.server && o.workiq));
  return needs ? { field: "worker-workiq", text: `the MCP server ${needs.server} in '${needs.folder}' needs it: tick this, or take that server off` } : null;
}

/// The dialog's problems, for formReady: what can't be sent, and what the agent refused until its
/// field changes. A new worker's name and providers are submitWorker's.
function workerProblems() {
  const { refused } = workerEdit ?? workerNew;
  const { providers, memory = {}, mcp, workiq } = workerEdit ? workerChanges() : {};
  const problems = [];
  // An edit of something else isn't held up by what the worker has already.
  const signIn = !workerEdit || mcp || (workiq !== undefined && !workerEdit.start.release) ? workerSignInProblem() : null;
  if (signIn) problems.push(signIn);
  // The agent takes only servers the owner's folders offer, in place of all the worker has.
  const own = mcp ? workerKeptServers()[0]?.folder : undefined;
  if (own !== undefined) {
    problems.push({
      field: "worker-folders-field",
      text: `Changes to the MCP servers can't be saved while ${own}, which only ${workerEdit.start.name} shares, has servers: they would be lost. Take ${own} off first, or put the other servers back.`,
    });
  }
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
    mcp: "worker-folders-field",
    workiq: "worker-workiq",
    "mcp, workiq": "worker-workiq",
    skills: "worker-skills-field",
    "memory.context": "worker-context-field",
    "memory.lessons": "worker-lessons",
    "memory.retention_days": "worker-retention",
  };
  const name = Object.keys(fields).find((field) => message.startsWith(`${field}: `));
  if (!name) return null;
  const text = message.slice(name.length + 2);
  // One about a folder's server goes under that folder.
  const servers = name !== "mcp" ? null : [...document.querySelectorAll("#worker-folders [data-worker-mcp]")]
    .find((box) => !box.hidden && text.includes(`'${box.getAttribute("data-worker-mcp")}'`));
  return { field: servers?.id ?? fields[name], text };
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
  let said = workerSaid();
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
      said = workerSaid();
    } else if (waits && (changes.folders || changes.mcp)) {
      const now = workerState.list.find((w) => w.name === name)?.folders ?? [];
      const kept = (f) => now.includes(f) || !had.includes(f);
      if (changes.folders) changes.folders = changes.folders.filter(kept);
      if (changes.mcp) changes.mcp = changes.mcp.filter(({ folder }) => kept(folder));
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
      // Show changes that arrived while saving before placing a refusal under a folder.
      renderEditedFolders(name);
      const refused = workerRefused(err.message);
      if (!refused) {
        error.textContent = err.message;
      } else {
        edit.refused = { ...refused, value: said(refused.field) };
        if (formReady(form, workerProblems)) error.textContent = "Not saved: what you chose was changed while it was saving. Save it again.";
      }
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
    edit.given = (changes.mcp ?? edit.given).filter(({ folder }) => saved.folders.includes(folder));
    if (changedSince) {
      // It may have fewer folders than were sent, or others, since its owner's changed meanwhile.
      edit.start = { ...edit.start, folders: changes.folders ?? edit.start.folders };
      renderEditedFolders(name);
      edit.start = saved;
      error.textContent = "Saved, but not what you changed while it was saving. Save again to keep it.";
    } else dialog.close();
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
  const folders = workerFolderPicks();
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
  const form = $("#worker-form");
  workerNew.refused = null;
  if (!formReady(form, workerProblems)) return;
  const mcp = workerServerPicks();
  const skills = workerPicks("#worker-skills");
  // What is left out, the worker doesn't have.
  const body = JSON.stringify({
    name, role: workerRoleText($("#worker-role").value), providers, folders, start_with_owner: $("#worker-start").checked,
    ...($("#worker-workiq").checked ? { workiq: true } : {}),
    ...(mcp.length ? { mcp } : {}),
    ...(skills.length ? { skills } : {}),
  });
  const said = workerSaid();
  await busyButton(button, "Creating…", async () => {
    try {
      const res = await api("/api/workers", { method: "POST", body });
      $("#worker-dialog").close();
      if (res.error) toast(`Created ${name}, but it didn't start: ${res.error}`, "error");
      else toast(res.started ? `Created ${name}; it's starting` : `Created ${name}`);
      await loadWorkers().catch(() => {});
    } catch (err) {
      const refused = workerRefused(err.message);
      if (refused) {
        workerNew.refused = { ...refused, value: said(refused.field) };
        if (formReady(form, workerProblems)) error.textContent = "Not created: what you chose was changed meanwhile. Create it again.";
        return;
      }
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
    (more ?? $("#add-worker-btn"))?.focus({ preventScroll: Boolean(more) });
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
    // The page stays where it was behind the dialog, though its opener is partly out of view (#4551).
    (workerOpener?.isConnected ? workerOpener : edited || $("#add-worker-btn"))?.focus({ preventScroll: true });
  });
  $("#worker-role").addEventListener("input", () => {
    const role = $("#worker-role");
    const text = workerRoleText(role.value);
    if (text !== role.value) {
      const at = role.selectionStart;
      role.value = text;
      role.setSelectionRange?.(at, at);
    }
    drawWorkerRole();
  });
  const filter = $("#worker-skills-filter");
  // Filtering changes nothing of the worker: it isn't an edit to discard, nor is Enter in it a Save.
  filter.addEventListener("input", (e) => {
    e.stopPropagation();
    filterWorkerSkills();
  });
  filter.addEventListener("keydown", (e) => {
    if (e.key === "Enter") e.preventDefault();
  });
  $("#worker-skills").addEventListener("change", countWorkerSkills);
  $("#worker-memory-open").addEventListener("click", () => {
    $("#worker-memory-none").hidden = true;
    $("#worker-memory-field").hidden = false;
    ($("#worker-context input") ?? $("#worker-lessons")).focus();
  });
  $("#worker-lessons").addEventListener("input", () => offerWorkerLessons());
  $("#worker-form").addEventListener("submit", submitWorker);
});
