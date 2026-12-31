// Proofkin web UI: remote access through a private Microsoft Dev Tunnel (#1090), the Remote
// access (Dev Tunnel) card in Settings. With the devtunnel CLI the owner installed and signed
// in to, the agent sets up a private tunnel to this web UI's port, hosts it, checks it end to
// end, replaces it when the relay wedged its port, and removes it. The card works only on this
// computer, never through a tunnel host. Uses app.js helpers: $, el, api, toast, confirmDialog,
// copy and stamp.
"use strict";

/// What the agent said (`info`), whether this tab is at another host (`remote`), the last
/// action's error in the server's words, and the action that runs now.
const tunnelState = { info: null, remote: false, loadError: "", error: "", busy: null };

const TUNNEL_ACTIONS = {
  setup: { path: "/api/tunnel/setup", method: "POST", label: "Set up", running: "Setting up…",
    done: (info) => `Tunnel set up at ${info.tunnel?.url ?? "its address"}: start it to use it` },
  start: { path: "/api/tunnel/start", method: "POST", label: "Start", running: "Starting…",
    done: (info) => (info.check?.ok ? "Tunnel started and checked" : "Tunnel started: see its check") },
  stop: { path: "/api/tunnel/stop", method: "POST", label: "Stop", running: "Stopping…", done: () => "Tunnel stopped" },
  check: { path: "/api/tunnel/check", method: "POST", label: "Check now", running: "Checking…",
    done: (info) => (info.check?.ok ? "The tunnel passed its check" : "The tunnel failed its check") },
  replace: {
    path: "/api/tunnel/replace", method: "POST", label: "Replace", running: "Replacing…",
    done: (info) => `Tunnel replaced: the web UI now answers at ${info.replaced?.url ?? info.tunnel?.url}`,
    confirmation: ({ tunnel }) => ({
      title: "Replace the Dev Tunnel?",
      body: `This deletes the tunnel ${tunnel.id} and the web UI stops answering at ${tunnel.host}. A new private tunnel and its host replace them: open tabs there need the new address.`,
      confirm: "Replace tunnel",
      danger: true,
      irreversible: true,
    }),
  },
  remove: {
    path: "/api/tunnel", method: "DELETE", label: "Remove", running: "Removing…", done: () => "Tunnel removed",
    confirmation: ({ tunnel }) => ({
      title: "Remove the Dev Tunnel?",
      body: `This stops and deletes the tunnel ${tunnel.id}, and the web UI stops answering at ${tunnel.host}. Tabs there stop working. You can set up a new one later.`,
      confirm: "Remove tunnel",
      danger: true,
      irreversible: true,
    }),
  },
};

/// Loads the card: with `refresh`, the agent asks the devtunnel CLI again now (it answers from
/// what the CLI said last, and a tunnel event follows if that changes). It never rejects: the
/// page's other parts load beside it.
async function loadTunnel(refresh = false) {
  try {
    tunnelState.info = await api(refresh === true ? "/api/tunnel?refresh=1" : "/api/tunnel");
    tunnelState.remote = false;
    tunnelState.loadError = "";
  } catch (err) {
    if (err?.body?.remote) {
      tunnelState.remote = true;
      tunnelState.info = null;
    } else {
      tunnelState.loadError = err?.message ?? String(err);
    }
  }
  renderTunnel();
}

/// The agent said the tunnel changed (hosted, stopped, checked).
function onTunnelEvent() {
  if (tunnelState.busy || tunnelState.remote) return;
  if (typeof settingsPage !== "undefined") settingRead("tunnel", loadTunnel);
  else loadTunnel();
}

/// The card's state in a few words, for the Settings page; null until it is known.
function tunnelSummary() {
  if (tunnelState.remote) return "Only on this computer";
  const info = tunnelState.info;
  if (!info) return null;
  if (!info.tunnel) {
    if (info.ready === "not-installed") return "devtunnel not installed";
    if (info.ready === "signed-out") return "Not signed in to Dev Tunnels";
    return "Not set up";
  }
  if (!info.hosted) return "Stopped";
  if (info.check?.wedged) return "Running · live stream wedged";
  if (!info.hosting?.running) return "Restarting";
  if (info.check && !info.check.ok) return "Running · check failed";
  return info.check?.ok ? "Running · healthy" : "Running";
}

/// A command to run on this computer, with a button that copies it.
function tunnelCommand(label, command) {
  return el("div", { class: "connect-row tunnel-command" },
    el("span", { class: "connect-label", text: label }),
    el("code", { class: "mono connect-value", text: command }),
    el("button", { "data-icon": "copy", type: "button", class: "btn small", "aria-label": `Copy the ${label.toLowerCase()} command`, onclick: () => copy(command, "Command") }, "Copy"));
}

/// The button for action `name`: while an action runs, every one is disabled, and the running
/// one says so.
function tunnelButton(name, { primary = false, danger = false, disabled = false, describedBy } = {}) {
  const action = TUNNEL_ACTIONS[name];
  const running = tunnelState.busy === name;
  return el("button", {
    type: "button",
    class: `btn small${primary ? " primary" : ""}${danger ? " danger" : ""}`,
    "data-tunnel-action": name,
    ...drawnBusy(tunnelState.busy !== null), disabled: tunnelState.busy === null && disabled,
    "aria-describedby": describedBy,
    onclick: () => tunnelAction(name),
  }, running ? action.running : action.label);
}

/// Whether the devtunnel CLI is ready, and the commands that make it so.
function tunnelReadiness(info) {
  if (info.ready === "ready") {
    return [el("p", { class: "small", text: `devtunnel CLI: installed and signed in${info.login ? ` as ${info.login}` : ""}.` })];
  }
  // The agent hasn't heard from the CLI yet: a tunnel event loads the card once it has.
  if (info.ready === "checking") {
    return [el("p", { class: "muted small", role: "status", text: "Checking the devtunnel CLI…" })];
  }
  const again = el("button", { "data-icon": "refresh", type: "button", class: "btn small", "data-tunnel-action": "recheck", ...drawnBusy(tunnelState.busy !== null),
    onclick: () => loadTunnel(true) }, "Check again");
  const docs = el("a", { href: info.docs, target: "_blank", rel: "noopener noreferrer", text: "the devtunnel CLI's page" });
  if (info.ready === "not-installed") {
    return [
      el("p", { class: "small warn-text", text: "The devtunnel CLI isn't installed on this computer. Install it, then sign in to it:" }),
      tunnelCommand("Install", info.install),
      tunnelCommand("Sign in", info.sign_in),
      el("p", { class: "muted small" }, "Other ways to install it are on ", docs, ". Proofkin never signs in for you."),
      el("div", { class: "form-actions start" }, again),
    ];
  }
  return [
    el("p", { class: "small warn-text", text: "The devtunnel CLI isn't signed in. Sign in on this computer with your Microsoft or GitHub account (Proofkin never signs in for you):" }),
    tunnelCommand("Sign in", info.sign_in),
    info.why ? el("p", { class: "muted small", text: `It said: ${info.why}` }) : null,
    el("div", { class: "form-actions start" }, again),
  ];
}

/// What the card shows before a tunnel is set up: what the profile still needs, and Set up.
function tunnelSetUp(info) {
  const parts = [];
  for (const need of info.missing ?? []) {
    parts.push(el("p", { class: "small warn-text", text: need.what }), tunnelCommand("Run", need.command));
  }
  parts.push(el("p", { class: "muted small", id: "tunnel-setup-hint",
    text: info.missing?.length
      ? "Set up needs these first."
      : `Set up makes a private tunnel (only you can open it) to this web UI's port ${info.port}, and lets the web UI answer at its address with a GitHub sign-in.` }));
  if (!info.fixed_port) {
    parts.push(el("p", { class: "small warn-text", text: `Start the agent with --ui-port ${info.port}, so the tunnel's port stays the web UI's when it starts again.` }));
  }
  parts.push(el("div", { class: "form-actions" },
    tunnelButton("setup", { primary: true, disabled: info.ready !== "ready" || (info.missing?.length ?? 0) > 0, describedBy: "tunnel-setup-hint" })));
  return parts;
}

/// When the host process runs, or when it starts again after it stopped on its own.
function tunnelHostingText(info) {
  if (!info.hosted) return "Stopped";
  const h = info.hosting ?? {};
  if (h.running) return `Running since ${stamp(h.since_ms)}${h.restarts ? ` (restarted ${h.restarts} ${h.restarts === 1 ? "time" : "times"})` : ""}`;
  if (h.next_start_ms) return `Stopped on its own (${h.last_stop ?? "no reason given"}); starts again at ${stamp(h.next_start_ms)}`;
  return "Starting";
}

/// The tunnel set up: its address, whether it runs, its last check, and what to do with it.
function tunnelFacts(info) {
  const t = info.tunnel;
  const check = info.check;
  const parts = [];
  const facts = el("dl", { class: "facts tunnel-facts" },
    el("dt", { text: "Address" }),
    el("dd", {}, el("code", { class: "mono", text: t.url }), " ",
      el("button", { "data-icon": "copy", type: "button", class: "btn small", "aria-label": "Copy the tunnel's address", onclick: () => copy(t.url, "Address") }, "Copy")),
    el("dt", { text: "Tunnel" }),
    el("dd", { text: `${t.id} · private · forwards port ${t.port}` }),
    el("dt", { text: "Host process" }),
    el("dd", { id: "tunnel-hosting", text: tunnelHostingText(info) }),
    el("dt", { text: "Last check" }),
    el("dd", { id: "tunnel-check-time", text: check ? `${stamp(check.at_ms)}: ${check.ok ? "passed" : "failed"}` : "Not checked yet" }));
  parts.push(facts);
  if (check) {
    parts.push(el("ul", { class: "list tunnel-check", role: "list", "aria-label": "Last check" },
      ...check.parts.map((p) => el("li", { class: `small${p.ok ? "" : " warn-text"}`, "data-part": p.name },
        el("strong", { text: `${p.ok ? "Passed" : "Failed"}: ${p.label}. ` }),
        el("span", { text: p.detail })))));
  }
  if (!t.host_allowed) {
    parts.push(el("p", { class: "small warn-text", text: `The web UI no longer answers at ${t.host}: replace or remove the tunnel.` }));
  }
  if (t.port !== info.port) {
    parts.push(el("p", { class: "small warn-text", text: `The tunnel forwards port ${t.port}, but the web UI listens on port ${info.port}: start the agent with --ui-port ${t.port}, or replace the tunnel.` }));
  }
  if (check?.wedged) {
    parts.push(el("p", { class: "small warn-text", id: "tunnel-wedged", text: "The page loads through the tunnel, but its live stream doesn't: the Dev Tunnels relay wedged its port. Replace makes a new private tunnel, moves the web UI to its address, and deletes this one." }));
  }
  parts.push(el("p", { class: "muted small", text: `The host process's output goes to ${info.log}. The agent checks the tunnel when it starts and every 10 minutes while it runs.` }));
  const ready = info.ready === "ready";
  parts.push(el("div", { class: "form-actions" },
    tunnelButton("remove", { danger: true }),
    check?.wedged ? tunnelButton("replace", { disabled: !ready }) : null,
    tunnelButton("check", { disabled: !info.hosted }),
    info.hosted ? tunnelButton("stop") : tunnelButton("start", { primary: true, disabled: !ready })));
  return parts;
}

function renderTunnel() {
  if (deferUntilSettings(renderTunnel)) return;
  const box = $("#tunnel");
  if (!box) return;
  $("#tunnel-error").textContent = tunnelState.error;
  if (tunnelState.remote) {
    box.replaceChildren(el("p", { class: "muted small", text: "Remote access is set up only on this computer: open the web UI at 127.0.0.1 with the agent's link (proofkin open). Through a tunnel host it can't be changed." }));
    return;
  }
  const info = tunnelState.info;
  if (!info) {
    box.replaceChildren(tunnelState.loadError
      ? el("p", { class: "small warn-text", text: `Could not load remote access: ${tunnelState.loadError}` })
      : el("p", { class: "muted small", text: "Loading…" }));
    return;
  }
  const parts = [];
  if (!info.tunnel || info.ready !== "ready") parts.push(...tunnelReadiness(info));
  if (info.tunnel) parts.push(...tunnelFacts(info));
  else if (info.ready === "ready") parts.push(...tunnelSetUp(info));
  box.replaceChildren(...parts.filter(Boolean));
}

/// Runs action `name`, after a confirmation that names what it deletes for Replace and Remove.
async function tunnelAction(name) {
  const action = TUNNEL_ACTIONS[name];
  if (tunnelState.busy) return;
  if (action.confirmation && tunnelState.info?.tunnel) {
    const ok = await confirmDialog(action.confirmation(tunnelState.info));
    if (!ok) return;
  }
  tunnelState.busy = name;
  tunnelState.error = "";
  renderTunnel();
  let failed = false;
  try {
    tunnelState.info = await api(action.path, { method: action.method });
    toast(action.done(tunnelState.info));
  } catch (err) {
    failed = true;
    tunnelState.error = err?.message ?? String(err);
    if (err?.body?.remote) tunnelState.remote = true;
  } finally {
    tunnelState.busy = null;
  }
  renderTunnel();
  if (failed && !tunnelState.remote) await loadTunnel();
}
