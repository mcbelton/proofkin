// ---------- rendering ----------
let savingPause = false;

async function changeAgentPause() {
  if (savingPause) return;
  savingPause = true;
  renderMe();
  try {
    const changed = await api("/api/pause", {
      method: "PUT", body: JSON.stringify({ paused: !state.me.paused }),
    });
    state.me.paused = changed.paused;
    state.me.standby = changed.standby;
  } catch (err) {
    toast(err.message, "error");
  } finally {
    savingPause = false;
    renderMe();
    if (focusLost()) $("#pause-agent")?.focus();
  }
}

function renderMe() {
  const me = state.me;
  if (!me) return;
  document.title = `${me.name} · Proofkin`;
  // Your name as you set it (#1890), else the profile's, as before; the profile stays its
  // identity, in the tooltip and the accessible description.
  const meName = $("#me-name");
  meName.textContent = me.display_name || me.name;
  const profile = me.display_name ? `Profile ${me.profile ?? me.name}` : "";
  meName.setAttribute("title", profile);
  meName.setAttribute("aria-description", profile);
  renderMeAvatar();
  const idChip = $("#me-id");
  idChip.textContent = me.short;
  idChip.title = `Endpoint id ${me.id} (click to copy)`;
  idChip.setAttribute("aria-label", `${me.short}: copy endpoint id`);

  const pill = $("#net-status");
  // While live updates are held back, the pill says so (see showStreamDelayed).
  if (pill.dataset.state !== "delayed") {
    const online = me.network === "local" || !!me.relay;
    pill.dataset.state = online ? "online" : "offline";
    pill.querySelector(".label").textContent =
      me.network === "local" ? "Local network" : me.relay ? "Online" : "Offline";
    pill.title = me.relay ? `Home relay: ${me.relay}` : me.network === "local" ? "Direct IP connections only" : "No relay reachable";
  }

  const restartBanner = $("#restart-banner");
  if (restartBanner) {
    restartBanner.hidden = !me.restart;
    const message = $("#restart-message");
    const said = me.restart?.text ?? "";
    if (message.textContent !== said) message.textContent = said;
  }
  whenSettingsReady(renderMeSettings);
}

function renderMeSettings() {
  const me = state.me;
  renderPeerReviewModel();
  $("#ticket").textContent = me.ticket;
  // Settings › This agent, Remote access, Models and providers, and Shared folders and checks.
  // Drawn again, a busy button keeps its focus (#2670): Pause, or a host's Remove.
  const focused = document.activeElement;
  const focusedHost = focused?.getAttribute?.("data-host");
  const refocus = focused?.id === "pause-agent" ? () => $("#pause-agent")
    : focusedHost ? () => [...document.querySelectorAll(".ui-hosts button")]
      .find((b) => b.getAttribute("data-host") === focusedHost)
      : null;
  const list = (id) => {
    const dl = $(id);
    dl.replaceChildren();
    return (k, v) => dl.append(el("dt", { text: k }), el("dd", {}, v));
  };
  const fact = list("#facts");
  fact("Profile", me.profile);
  fact("Network", me.network === "local" ? "Local (direct IPs)" : "Internet");
  list("#facts-access")("Web UI", webUiAccess(me));
  const serviceProfile = me.profile.startsWith("-") ? `--profile=${me.profile}` : `--profile ${me.profile}`;
  // Each word of a command whole on one line, as the Settings page's other commands (#1676).
  fact("Start at sign-in", me.service
    ? "The sign-in service runs this agent and restarts it after a failure."
    : me.service_configured
      ? el("span", {}, "Set up, but this copy was started by hand. Check it with ",
        el("code", {}, ...wholeWords(`proofkin service status ${serviceProfile}`)), ".")
      : el("span", {}, "Not set up. To start at sign-in and restart after a failure, run ",
        el("code", {}, ...wholeWords(`proofkin service install ${serviceProfile} -- --ui`)),
        " here, with your usual start options after --."));
  fact("Work from peers", el("div", { class: "row-actions" },
    el("span", { role: "status", text: me.standby ? "Offline (standby)" : me.paused ? "Paused" : "Not paused" }),
    el("button", {
      id: "pause-agent", type: "button", class: "btn small",
      // While it saves, it stays focusable but does nothing, named as it says (Saving…).
      "aria-disabled": savingPause && "true", "data-busy": savingPause,
      "aria-label": savingPause ? null : me.standby ? "Bring this agent online" : me.paused ? "Resume this agent" : "Pause this agent",
      title: me.paused ? "Take new work from peers again" : "Finish accepted work without taking new work from peers",
      onclick: changeAgentPause,
    }, savingPause ? "Saving…" : me.standby ? "Online" : me.paused ? "Resume" : "Pause")));
  if (refocus && !focused.isConnected) refocus()?.focus();
  // A restart its owner asked for (`proofkin --upgrade`) that waits for it to be idle (#1800).
  // The banner stays while the agent restarts: the state read once it is back clears it.
  if (me.restart) fact("Restart", el("span", { text: me.restart.text }));
  const model = list("#facts-models");
  const shared = list("#facts-shares");
  if (me.providers.length) {
    model("Providers", me.providers.map(providerLabel).join(", "));
    for (const a of me.accounts) model(providerLabel(a.provider), a.account);
    // The model and reasoning effort each provider's tasks run at unless they ask for
    // others, and what peers may ask for.
    model("Models", el("div", { class: "facts-models" },
      el("ul", { class: "share-list" }, ...me.providers.map((p) =>
        el("li", { text: `${providerLabel(p)}: ${modelsSummary(me.models?.[p])}` }))),
      el("button", {
        type: "button", class: "btn small", "aria-label": "Models of this agent",
        title: me.serving ? "Choose the models and reasoning levels peers may ask this agent for, and its defaults"
          : "Choose the models and reasoning levels your tasks here run with",
        onclick: (e) => openModelsDialog(null, e.currentTarget),
      }, "Models…")));
    model("Your own tasks", el("span", {}, `${ACCESS_SHORT[me.access] ?? me.access} in `,
      el("span", { class: "mono", text: me.workspace })));
    shared("Serves peers", me.serving ? "Yes" : "No: start this agent with --serve to run peers' tasks in shared folders.");
    if (me.serving) {
      shared("Shared folders", el("ul", { class: "share-list" },
        ...me.shares.map((s) => el("li", {},
          el("strong", { text: s.name }), ` · at most ${ACCESS_SHORT[s.max_access] ?? s.max_access}`,
          el("div", { class: "mono small", text: s.path }),
          shareChecksLine(s),
          s.plan_conventions ? el("div", { class: "small muted", text: planConventionsLine(s.plan_conventions) }) : null,
          (s.mcp ?? []).length ? el("div", { class: "small muted" }, "MCP servers: ",
            ...s.mcp.flatMap((m, i) => [i ? ", " : "", el("span", {
              class: "mono",
              title: `${m.describe}\nTools: ${m.tools.length ? m.tools.join(", ") : "all"}\nFor tasks with at least ${ACCESS_SHORT[m.access] ?? m.access} access`,
              text: m.name,
            })])) : null,
          s.preview ? el("button", {
            type: "button", class: "btn small link",
            title: s.preview === "review pack"
              ? "Preview this folder's review decks, design documents and prototype in a sandboxed tab"
              : "Preview prototype/index.html of this folder in a sandboxed tab",
            onclick: (e) => openPreview({ share: s.name }, e.currentTarget),
          }, s.preview === "review pack" ? "Preview review pack" : "Preview prototype") : null,
          el("button", {
            type: "button", class: "btn small link",
            title: "Read this folder's Markdown documents and their diagrams, drawn in a sandbox",
            "aria-label": `Documents of ${s.name}`,
            onclick: (e) => docsView.open({ share: s.name }, e.currentTarget),
          }, "Documents"),
          s.name === "data" ? null : el("div", { class: "share-team" },
            el("button", {
              type: "button", class: "btn small", "aria-label": `Checks of ${s.name}`,
              title: "See the checks this folder's files propose, keep, edit or drop them, and try them once",
              onclick: (e) => openChecksDetect(s.name, e.currentTarget),
            }, "Checks…"),
            el("span", { class: "muted small", text: "Propose checks from its files and try them once" })),
          s.name === "data" ? null : el("div", { class: "share-team" },
            el("button", {
              type: "button", class: "btn small", "aria-label": `Editing task limit for ${s.name}`,
              onclick: () => openShareTasks(s),
            }, "Task limit…"),
            el("span", { class: "muted small", text: `Editing tasks at once: ${s.task_limit ?? "any"}` })),
          s.name === "data" || !["workspace-write", "full"].includes(s.max_access) ? null : el("div", { class: "share-team" },
            el("button", {
              type: "button", class: "btn small", "aria-label": `Team plan for ${s.name}`,
              title: "Set what this agent's team does when a peer hands this folder a team step",
              onclick: (e) => openTeamDialog(s, e.currentTarget),
            }, "Team plan…"),
            teamLine(s) ? el("span", { class: "small muted", text: teamLine(s) }) : null),
          s.no_ci ? el("div", { class: "share-team" }, addCiButton(s.name),
            el("span", { class: "muted small", text: noCiLine(s) })) : null,
          s.worktrees && ["workspace-write", "full"].includes(s.max_access) ? el("div", { class: "share-team" }, pullRequestsToggle(s)) : null))));
    }
  } else {
    model("Providers", "None (delegates only)");
    // Its settings are its digital workers' (they run on its accounts) unless they set their own.
    const set = Object.entries(me.models ?? {}).map(([p, m]) => `${providerLabel(p)}: ${modelsSummary(m)}`);
    model("Digital workers run", el("div", { class: "facts-models" },
      set.length ? el("ul", { class: "share-list" }, ...set.map((t) => el("li", { text: t })))
        : el("span", { class: "muted", text: "Each provider's defaults" }),
      el("button", {
        type: "button", class: "btn small", "aria-label": "Models of this agent",
        title: "Choose the models and reasoning levels your digital workers use, unless they have their own",
        onclick: (e) => openModelsDialog(null, e.currentTarget),
      }, "Models…")));
    shared("Serves peers", "No: without a provider of its own, this agent runs no peers' tasks.");
  }
}

/** Whether a linked folder's repository keeps plan conventions, and why its file or any key of it is left out. */
function planConventionsLine(conventions) {
  if (conventions.error) return `Plan conventions: .proofkin/plan-conventions.md is left out: ${conventions.error}`;
  if (!conventions.kept) return "Plan conventions: none (.proofkin/plan-conventions.md)";
  return ["Plan conventions: kept in .proofkin/plan-conventions.md", ...(conventions.skipped ?? [])].join("; ");
}

/** A shared folder's checks (each named, its command in its tooltip) and, if it takes pull
 * request steps, the ones every round on its open pull requests runs too (#1018), and whose
 * review comments those rounds act on (#1213). */
function shareChecksLine(s) {
  const names = Object.keys(s.checks ?? {});
  const named = (list) => list.flatMap((name, i) => [i ? ", " : "",
    el("span", { class: "mono", title: s.checks?.[name] ?? "", text: name })]);
  const reviewFrom = ["Copilot", "you", "the person who asked", "the step's reviewers",
    ...(s.review_from ?? []).map((login) => (login.includes("@") ? login : `@${login}`))].join(", ");
  return el("div", { class: "small muted share-checks" },
    names.length ? el("div", {}, "Checks: ", ...named(names)) : el("div", { text: "Checks: only the built-in ones" }),
    s.pull_requests ? el("div", {}, "Pull request rounds also run: ",
      ...(s.pull_request_checks?.length ? named(s.pull_request_checks) : ["only their step's checks"])) : null,
    s.pull_requests ? el("div", {
      title: "Threads with anyone else's comments wait on the step's card for you. Name more accounts with: proofkin share pull-requests <folder> --review-from <logins>",
      text: `Review rounds act on comments from: ${reviewFrom}`,
    }) : null);
}

// The host whose Remove runs now, or null.
let removingUiHost = null;

/** How the web UI is protected, with the host names it also answers (e.g. a private Dev
 * Tunnel's, added with `proofkin ui hosts add`), each with how a tab signs in there and
 * Remove. */
function webUiAccess(me) {
  const hosts = me.ui_hosts ?? [];
  if (!hosts.length) return "Only on this computer (127.0.0.1); each tab needs this agent's link to sign in.";
  const linkOnly = me.ui_hosts_link_only ?? [];
  const how = (host) => {
    if (linkOnly.includes(host)) return "the agent's link alone, no GitHub sign-in";
    if (me.ui_github_app === false) return "needs a GitHub sign-in, but no GitHub app is set, so nothing opens it yet (proofkin ui github-app)";
    return "needs a GitHub sign-in";
  };
  return el("div", { class: "facts-models" },
    el("span", { text: "On this computer (127.0.0.1) with this agent's link, and also at these host names, where a tab signs in with GitHub as an account this profile allows unless the host says otherwise." }),
    el("ul", { class: "share-list ui-hosts" }, ...hosts.map((host) => el("li", {},
      el("span", { class: "mono", text: host }),
      el("span", { class: "muted small", text: how(host) }),
      el("button", {
        type: "button", class: "btn small danger", "data-icon": "trash", "data-host": host,
        // While one host is removed, every Remove stays focusable but does nothing (#2670).
        "aria-disabled": removingUiHost !== null && "true", "data-busy": removingUiHost === host,
        "aria-label": `${removingUiHost === host ? "Removing" : "Remove"} host ${host}`,
        title: "Stop the web UI answering at this host name",
        onclick: () => removingUiHost === null ? removeUiHost(host) : undefined,
      }, removingUiHost === host ? "Removing…" : "Remove")))),
    el("span", { class: "muted small", text: "Keep a tunnel to it private, and remove its host when you're done." }));
}

async function removeUiHost(host) {
  const ok = await confirmDialog({
    title: `Remove host ${host}?`,
    body: "The web UI stops answering at this host name, so tabs opened through it stop working. It still answers on this computer, and its other hosts stay.",
    confirm: "Remove host",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  removingUiHost = host;
  renderMe();
  try {
    const res = await api(`/api/ui-hosts/${encodeURIComponent(host)}`, { method: "DELETE" });
    state.me.ui_hosts = res.ui_hosts;
    state.me.ui_hosts_link_only = res.ui_hosts_link_only ?? [];
    toast(`The web UI no longer answers at ${host}`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    removingUiHost = null;
    renderMe();
    if (focusLost()) ($(".ui-hosts button") ?? $("#settings-access-h"))?.focus();
  }
}

function availabilityNotice(availability) {
  if (availability?.standby) return availability.pause === "at_your_request" ? "offline at your request" : "offline (standby)";
  const n = availability?.waiting_for_idle;
  return n == null ? null : `going offline when idle · ${n} ${n === 1 ? "step" : "steps"} left`;
}

function peerReportsPause(peer) {
  const report = peer.availability?.pause;
  return report == null ? !!peer.load?.paused : report !== "online";
}

/** What holds a queued task back on its peer's machine, in the words the peer's badge, the
 * squad's line and Tasks share (#4247). `kind` is memory, disk, cpu, budget or check; `used` is
 * how much of its task budget the machine runs ("5 of 5"), when known. */
function holdWords(kind, used) {
  if (kind === "budget") return used ? `machine at ${used}` : "machine at its task budget";
  return `waiting for ${{ memory: "memory", disk: "disk", cpu: "CPU", check: "a check slot" }[kind]}`;
}

/** The hold a queued task's progress line reports: { kind, words }, or null for any other wait.
 * A pull request step's line may name its round first ("CI fix 1 of 3: waiting for memory: …").
 * A line saying why a step left another peer names that peer's hold, so it doesn't count. */
function reportedHold(progress) {
  if (progress?.phase !== "queued" || progress.waiting) return null;
  const said = (progress.text ?? "").match(/^(?:(?:review round|CI fix|conflict update|update with|merge before) .*?: )?waiting for (?:(memory|disk space|the processors|a check slot)\b|a free slot on this machine\b(?:: (\d+ of \d+) in use)?)/);
  if (!said) return null;
  const kind = { memory: "memory", "disk space": "disk", "the processors": "cpu", "a check slot": "check" }[said[1]] ?? "budget";
  return { kind, words: holdWords(kind, said[2]) };
}

/** What holds the queue of `peer`, which has free slots of its own: `queue`, the words for the
 * next queued task first, and `checks`, those for what holds only its machine's checks. Only the
 * peer knows what holds either: this agent's tasks there (`own`) report it, and its load says it
 * whoever's work waits (`queue.holds`, `queue.check_holds`; not from an older release). Its
 * machine's readings can't tell: its tasks may wait only for a folder, it may start work whatever
 * its floors and ceiling, and its budget and check slots count its own Proofkin home's work, while
 * the readings of a Windows host and its WSL guests are counted together (#2268). */
function peerQueueHolds(peer, own) {
  const places = peer.queue?.tasks ?? [];
  const place = (t) => places.find(({ origin }) => origin && (t.step
    ? origin.plan === t.plan && origin.step === t.step : origin.task === t.id))?.place ?? Number.MAX_SAFE_INTEGER;
  const waiting = own.filter((t) => t.progress?.phase === "queued").sort((a, b) => place(a) - place(b));
  const reports = [...waiting.map((t) => t.progress),
    ...(peer.queue?.holds ?? []).map((text) => ({ phase: "queued", text }))];
  const queue = new Map();
  for (const hold of reports.map(reportedHold).filter(Boolean)) {
    if (!queue.has(hold.kind)) queue.set(hold.kind, hold.words);
  }
  const checks = (peer.queue?.check_holds ?? []).map((text) => reportedHold({ phase: "queued", text }))
    .filter((hold) => hold && !queue.has(hold.kind));
  return { queue: [...queue.values()], checks: checks.map(({ words }) => words) };
}

/** How busy the peer says it is, with the latest progress of our own tasks there, and what
 * holds its queue while it has free slots of its own (#4247). */
function peerState(peer, tasks) {
  const control = availabilityNotice(peer.availability);
  if (control) return { kind: "paused", text: control, squad: control, title: control };
  const load = peer.load ?? {};
  const { running = 0, queued = 0, slots = 0, yours = 0, waiting } = load;
  // A peer that reports its queue's limit (#1107): "2 of 10 queued"; an older one, "2 queued".
  const limit = typeof load.queue_limit === "number" ? load.queue_limit : null;
  const full = limit != null && queued >= limit;
  const own = tasks.filter((t) => t.status === "running" && !t.workiq && !t.availability
    && t.target.split(":", 1)[0] === peer.name);
  const waits = [
    [waiting?.github, "on GitHub"],
    [waiting?.owner, "for its owner"],
    [waiting?.team, "on its team"],
  ].filter(([n]) => n > 0);
  const total = waits.reduce((sum, [n]) => sum + n, 0);
  const inferred = !running && !queued && !waiting && own.length > 0;
  const lines = peer.load ? [
    `${running} running in ${slots} task slots; ${queued} queued for a slot${limit != null ? `; at most ${limit} may wait` : ""}${yours ? `; ${yours} of those are yours` : ""}`,
  ] : [];
  if (full) lines.push("Its queue is full: a task sent now is refused, and a plan's step waits here for room.");
  // Another person's peer that shares only its slots and whether it has room (#1214).
  if (load.machine_withheld) lines.push(load.room ? "It has room for a task now." : "It has no room for a task now.");
  lines.push(...waits.map(([n, where]) => `${n} waiting ${where} (not using a slot)`));
  if (inferred) lines.push("This peer hasn't reported what your tasks are waiting for.");
  for (const t of own) {
    const name = t.step ? `step ${t.step}` : `task #${t.id}`;
    lines.push(t.progress?.text ? `${name}: ${t.progress.text}` : name);
  }
  const remotePause = peerReportsPause(peer);
  if (peer.paused || remotePause) {
    if (remotePause) lines.unshift(peer.availability?.pause === "at_your_request"
      ? "Paused at your request" : "Paused by its owner");
    if (peer.paused) lines.unshift("Paused by you");
    const finishing = Math.max(running + queued + total, own.length);
    const text = finishing ? `paused · finishing ${finishing}` : "paused";
    return { kind: "paused", text, squad: text, title: lines.join(String.fromCharCode(10)) };
  }
  const holds = queued && running < slots ? peerQueueHolds(peer, own) : { queue: [], checks: [] };
  const [next, ...others] = holds.queue;
  if (others.length) lines.push(`Also holding its queue: ${others.join("; ")}`);
  if (holds.checks.length) lines.push(`Holding its machine's checks: ${holds.checks.join("; ")}`);
  const title = lines.join(String.fromCharCode(10));
  if (running || queued) {
    const details = waits.map(([n, where]) => `${n} ${where}`);
    if (queued) {
      const count = limit != null ? `${queued} of ${limit} queued` : `${queued} queued`;
      details.unshift(next ? `${count}: ${next}` : count);
    }
    return { kind: "busy", text: [`${running}/${slots} busy`, ...details].join(" · "),
      squad: [`${running} running`, ...details].join(" · "), title };
  }
  const kind = total || inferred ? "waiting" : "idle";
  const text = waits.length === 1 ? `${total === 1 ? "" : `${total} `}waiting ${waits[0][1]}`
    : total ? `${total} waiting` : kind;
  return { kind, text, squad: text, title };
}

function loadBadge(p) {
  const { kind, text, title } = peerState(p, state.tasks);
  const waiting = p.load?.waiting;
  let wait = null;
  if (kind === "waiting") {
    if (waiting?.owner > 0) wait = "person";
    else if (waiting?.github > 0 || waiting?.team > 0) wait = "external";
  }
  return el("span", { id: `peer-load-${p.id}`, class: `badge ${kind === "idle" ? "neutral" : kind}`,
    "data-wait": wait, hidden: kind === "idle" && (!p.load || !p.capabilities.length), title, text });
}

/** The machine a peer runs on, short: who shares it, only the work running there now and
 * what it has left; every count and number in its tooltip. */
function machineLine(peer) {
  const m = peer.machine;
  if (!m) return null;
  const others = state.peers.filter((p) => p.id !== peer.id && p.machine?.id === m.id);
  const shared = others.length ? `shared with ${others.map((p) => p.name).join(", ")}` : null;
  const count = (n, item) => `${n} ${item}${n === 1 ? "" : "s"}`;
  const busy = [
    m.tasks_running ? `${count(m.tasks_running, "task")} running` : null,
    m.checks_running ? `${count(m.checks_running, "check")} running` : null,
    m.checks_waiting ? `${count(m.checks_waiting, "check")} waiting for a slot` : null,
  ];
  const resources = machineResources(m.resources);
  return el("span", {
    class: "peer-machine",
    title: [`Machine ${m.id}`, shared, `${count(m.tasks_running, "task")} running, ` +
      `${count(m.checks_running, "check")} running, ${count(m.checks_waiting, "check")} waiting for a slot`,
    resources.full].filter(Boolean).join(" · "),
    text: [`Machine ${m.id.slice(0, 8)}`, shared, ...busy, resources.short].filter(Boolean).join(" · "),
  });
}

/** What a connected peer's hello last told this boss of its machine (#2311, #886): whether it
 * is company-managed, then the Microsoft Dev Box it is, each with how the peer knows it (found
 * on the machine, or set by its owner). Work repositories and Microsoft 365 content stay off a
 * personal machine and one not known to be managed (its agent couldn't tell, or its release
 * doesn't say), as squad placement skips it: its line says so, and the unknown one how to say
 * it is managed. */
function peerDeviceNode(p) {
  const how = (fact) => (fact.source === "set" ? "set by its owner" : "found on the machine");
  const kind = { managed: "Company-managed machine", personal: "Personal machine" }[p.device?.management];
  const box = p.devbox;
  const command = "proofkin agent device managed --profile <its profile>";
  return el("span", { class: "peer-device" },
    el("span", {
      class: "peer-managed",
      title: "Company-managed: Entra joined, domain joined or enrolled in mobile device management. Work repositories and Microsoft 365 content go only to such machines.",
      text: kind ? `${kind}: ${how(p.device)}`
        : "Not known to be company-managed: its agent couldn't tell, or its release doesn't say",
    }),
    p.device?.management === "managed" ? null : el("span", { class: "muted small peer-kept-off" },
      "Work repositories and Microsoft 365 content stay off it.",
      kind ? null : [" If it is company-managed, run ", el("code", {}, ...wholeWords(command)),
        " there and start its agent again (upgrading an older release)."]),
    box ? el("span", {
      class: "peer-devbox",
      text: `Dev Box ${box.name} in project ${box.project} of dev center ${box.dev_center}: ${how(box)}`,
    }) : null);
}

/** Bytes in GiB to a tenth, rounded down, as the worker says it: "1.4 GiB", "2 GiB". */
function machineGib(bytes) {
  const tenths = Math.floor((bytes * 10) / 2 ** 30);
  return `${Math.floor(tenths / 10)}${tenths % 10 ? `.${tenths % 10}` : ""} GiB`;
}

/** A machine's processors, memory and disk space: short for its line, in full for its
 * tooltip, or that its agent (an older one) reported none. */
function machineResources(r) {
  const short = [];
  const full = [];
  const n = (value) => typeof value === "number";
  if (n(r?.processors) || n(r?.cpu_percent)) {
    const processors = n(r.processors)
      ? `${r.processors} processor${r.processors === 1 ? "" : "s"}` : "processors";
    const cpu = n(r.cpu_percent) ? `${r.cpu_percent}% busy` : null;
    short.push([processors, cpu].filter(Boolean).join(", "));
    full.push([processors, cpu && `${cpu} over the last minute`].filter(Boolean).join(", "));
  }
  if (n(r?.memory_total) && n(r?.memory_available)) {
    const memory = `${machineGib(r.memory_available)} of ${machineGib(r.memory_total)} memory available`;
    short.push(memory);
    full.push(memory);
  }
  const disks = [r?.home_disk, ...(r?.worktree_disks || [])].filter(Boolean);
  if (disks.length) {
    const fullest = disks.reduce((a, b) => (b.free < a.free ? b : a));
    short.push(`${machineGib(fullest.free)} of ${machineGib(fullest.total)} disk free`);
    full.push(`disk: ${disks.map((d) => `${machineGib(d.free)} of ${machineGib(d.total)} free`).join(", ")}`);
  }
  if (n(r?.worktrees_size)) full.push(`worktrees take ${machineGib(r.worktrees_size)}`);
  if (n(r?.session_logs_size)) full.push(`model session logs take ${machineGib(r.session_logs_size)}`);
  if (!full.length) return { short: "resources not reported", full: "resources not reported" };
  return { short: short.join(" · "), full: full.join("; ") };
}

const peerUpgradePending = new Set();
const peerUpgradeErrors = new Map();

async function requestPeerUpgrade(peer, now = false) {
  if (now && !(await confirmDialog({
    title: `Upgrade ${peerShown(peer.name)} now?`,
    body: `It stops the tasks it runs for peers now, installs Proofkin v${peer.upgrade_to} and restarts, as proofkin --upgrade does on its machine. The plans that sent those tasks see them stopped. Its own work still ends first.`,
    confirm: `Upgrade ${peerShown(peer.name)} now`,
    danger: true,
    irreversible: true,
  }))) return;
  peerUpgradePending.add(peer.id);
  peerUpgradeErrors.delete(peer.id);
  renderPeers();
  try {
    await api("/api/peers/upgrade", {
      method: "POST", body: JSON.stringify(now ? { peer: peer.id, now: true } : { peer: peer.id }),
    });
  } catch (err) {
    peerUpgradeErrors.set(peer.id, err.message);
  } finally {
    peerUpgradePending.delete(peer.id);
    renderPeers();
  }
}

// How long an upgrade request has waited: "45 min", "2 h 5 min".
function upgradeWaited(sinceMs, nowMs = Date.now()) {
  const minutes = Math.max(0, Math.floor((nowMs - sinceMs) / 60000));
  if (minutes < 1) return "less than a minute";
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (!h) return `${m} min`;
  return m ? `${h} h ${m} min` : `${h} h`;
}

// One thing that holds a peer's upgrade off (#2898), in words: "step review of plan 2558", or
// "review round 1 of 3 of pull request #42".
function upgradeHoldWords(hold) {
  if (hold.kind === "round") return `${hold.round} of pull request #${hold.pull_request}`;
  return hold.plan != null ? `step ${hold.step} of plan ${hold.plan}` : `step ${hold.step}`;
}

// What holds a peer's upgrade off, all of it: "step review of plan 2558 runs on it", "a and b
// run on it"; null when nothing does.
function upgradeHoldsText(holds) {
  return upgradeListText(holds, "runs on it", "run on it");
}

// `holds` in words, then what they do: `one` for a single one, else `many`; null for none.
function upgradeListText(holds, one, many) {
  const words = (holds ?? []).map(upgradeHoldWords);
  if (!words.length) return null;
  const list = words.length === 1 ? words[0] : `${words.slice(0, -1).join(", ")} and ${words.at(-1)}`;
  return `${list} ${words.length === 1 ? one : many}`;
}

// What its accepted upgrade request is doing, how long it has waited, what holds it (#2898)
// and, while it drains, how many steps still run there and which steps pinned to it
// wait for the upgrade (#4163).
function peerUpgradeWaitText(p, nowMs = Date.now()) {
  const pinned = upgradeListText(p.waiting_for_upgrade, "waits for the upgrade", "wait for the upgrade");
  const request = peerUpgradeRequestText(p, nowMs);
  return [request, pinned].filter(Boolean).join(" · ") || null;
}

function peerUpgradeRequestText(p, nowMs) {
  const wait = p.upgrade_wait;
  // Its request is over, and `upgrade_to` is this agent's release now, maybe a newer one.
  if (p.upgrade_status === "restarting" && p.waiting_for_upgrade?.length) return "restarting onto its upgrade";
  if (!wait) return null;
  if (wait.installing) return `installing v${wait.version}`;
  const waited = upgradeWaited(wait.since_ms, nowMs);
  const held = upgradeHoldsText(wait.holds);
  const by = held ? `: ${held}` : "";
  if (wait.now) return `stopping its tasks to upgrade to v${wait.version} now · waited ${waited}${by}`;
  if (wait.draining) {
    const left = wait.steps_left === 1 ? "1 step left" : `${wait.steps_left} steps left`;
    return `draining to upgrade to v${wait.version} · ${left} · waited ${waited}${by}`;
  }
  return `waiting ${waited} to upgrade to v${wait.version}${by || " when idle"}`;
}

/** Settings › Peers: how long a connected peer has waited to upgrade, and what holds it (#2898).
 * The page's timers move the time on each second (see `upgradeWaitTick`). */
function trustUpgradeWait(t) {
  const peer = t.connected ? state.peers.find((p) => p.id === t.id) : null;
  const text = peer ? peerUpgradeWaitText(peer) : null;
  if (!text) return null;
  return el("span", {
    class: peer.upgrade_wait?.draining ? "trust-upgrade-wait warn-text" : "trust-upgrade-wait",
    "data-upgrade-wait": peer.id,
    text: upgradeWaitWords(text, true),
  });
}

/** A peer's upgrade wait (see `peerUpgradeWaitText`) as Settings › Peers says it (`settings`,
 * capitalized), or as its card goes on after its owner. */
function upgradeWaitWords(text, settings) {
  return settings ? `${text[0].toUpperCase()}${text.slice(1)}` : ` · ${text}`;
}

/** The time a peer's upgrade wait says in `span` (a card's or Settings' with
 * `data-upgrade-wait`), moved on to `nowMs`: the rest changes only with the peer's state. */
function upgradeWaitTick(span, nowMs) {
  const peer = state.peers.find((p) => p.id === span.dataset.upgradeWait);
  const text = peer ? peerUpgradeWaitText(peer, nowMs) : null;
  if (!text) return;
  const settings = (span.getAttribute("class") ?? "").split(" ").includes("trust-upgrade-wait");
  const words = upgradeWaitWords(text, settings);
  if (span.textContent !== words) span.textContent = words;
}

const peerPausePending = new Set();

function peerPauseButton(peer) {
  const action = peer.paused ? "Resume" : "Pause";
  const pending = peerPausePending.has(peer.id);
  return el("button", {
    id: `peer-pause-${peer.id}`,
    type: "button", class: "btn small", ...drawnBusy(pending),
    // While it saves, it is named as it says (Saving…).
    "aria-label": pending ? null : `${action} ${peerShown(peer.name)} for this agent`,
    title: peer.paused ? "Send this peer new work again if its owner allows it"
      : "Only stops this boss from sending it new work. The peer isn't told, and its own availability doesn't change.",
    onclick: (event) => changePeerPause(peer, event.currentTarget.id),
  }, pending ? "Saving…" : action);
}

async function changePeerPause(peer, buttonId) {
  peerPausePending.add(peer.id);
  renderPeers();
  try {
    const { paused } = await api(`/api/trust/${encodeURIComponent(peer.id)}/pause`, {
      method: "PUT", body: JSON.stringify({ paused: !peer.paused }),
    });
    for (const p of [...state.peers, ...state.trusted]) if (p.id === peer.id) p.paused = paused;
  } catch (err) {
    toast(err.message, "error");
  } finally {
    peerPausePending.delete(peer.id);
    renderPeers();
    if (focusLost()) document.getElementById(buttonId)?.focus();
  }
}

const availabilityPending = new Set();
const availabilityErrors = new Map();

/** A peer's or digital worker's availability, as a setting: each choice says what it does to
 * the work running there. Its status (busy, paused, going offline) is the chip beside its name.
 * `restarting`: it goes offline only to come back, so any choice is sent, also the current one. */
function availabilityMenu({ name, key, route, availability, paused, offline, disabled, restarting, render, refresh }) {
  const pending = availabilityPending.has(key);
  const draining = availability?.waiting_for_idle != null;
  const current = offline ? "off" : draining ? "offline" : paused ? "paused" : "online";
  const choose = (choice) => () => choice === current && !restarting ? undefined
    : setAvailability({ name, key, route, availability, render, refresh }, choice);
  return el("div", { class: "availability-control" },
    menuButton({
      id: key, label: pending ? "Saving…" : "Availability",
      ariaLabel: `${pending ? "Saving availability" : "Availability"} for ${name}`,
      title: "Keep it online, pause its new work, or take it offline", ...drawnBusy(pending), disabled: !pending && disabled,
      items: [
        { text: "Online", hint: "Takes new work", checked: current === "online", onclick: choose("online") },
        { text: "Paused", hint: "Finishes what it's running; takes no new work", checked: current === "paused",
          disabled: offline, onclick: choose("paused") },
        { text: "Offline when idle", hint: "Goes offline once its work is done", checked: current === "offline",
          disabled: offline, onclick: choose("offline") },
        offline
          ? { text: "Offline", hint: "Choose Online to bring it back", checked: true, disabled: true, onclick: choose("off") }
          : { text: "Offline now…", hint: "Stops what it's running now", checked: false, danger: true, onclick: choose("now") },
      ],
    }),
    availabilityErrors.has(key) ? el("span", {
      class: "form-error", role: "alert", text: availabilityErrors.get(key),
    }) : null);
}

function offlineNowText(name, availability) {
  const steps = availability?.steps ?? [];
  const other = Math.max(0, (availability?.steps_left ?? 0) - steps.length);
  const work = steps.length ? ` This stops ${steps.join(", ")}${other ? ` and ${other} more` : ""}.`
    : " This stops any work still running there.";
  return `${name} will go offline now.${work} Auto-resume picks up interrupted runs when a worker can take them.`;
}

async function setAvailability({ name, key, route, availability, render, refresh }, choice) {
  const now = choice === "now";
  if (now && !await confirmDialog({
    title: `Take ${name} offline now?`, body: offlineNowText(name, availability),
    confirm: `Take ${name} offline now`, danger: true, irreversible: true,
  })) return;
  availabilityErrors.delete(key);
  availabilityPending.add(key);
  render();
  try {
    await api(route, {
      method: "POST", body: JSON.stringify({ state: now ? "offline" : choice, now }),
    });
    if (refresh) await refresh();
  } catch (err) {
    availabilityErrors.set(key, err.message);
  } finally {
    availabilityPending.delete(key);
    render();
    if (focusLost()) document.getElementById(key)?.focus();
  }
}

function peerAvailabilityMenu(peer) {
  // A grant for its limits only doesn't let this agent set its availability (#1107).
  if (!peer.can_control || peer.control_scope?.availability === false) {
    // Sharing chat context isn't the same as offering a chat responder.
    const offersWork = peer.capabilities.length || peer.shares?.length || peer.chat_workiq;
    return peer.paused || offersWork ? peerPauseButton(peer) : null;
  }
  return availabilityMenu({
    name: peer.name, key: `peer-control-${peer.id}`, route: `/api/peers/${encodeURIComponent(peer.id)}/control`,
    availability: peer.availability, paused: peerReportsPause(peer), offline: peer.availability?.standby,
    render: renderPeers,
  });
}

const peerDescriptionsOpen = new Set();

/** A peer's description: two lines, and More to read the rest. */
function peerDescription(p) {
  const long = p.role.length > 90;
  const open = peerDescriptionsOpen.has(p.id);
  const id = `peer-desc-${p.id}`;
  return el("span", { class: "peer-desc" },
    el("span", { class: long && !open ? "peer-desc-text clamped" : "peer-desc-text", text: p.role }),
    long ? el("button", {
      type: "button", id, class: "btn link small", "aria-expanded": String(open),
      "aria-label": `Show ${open ? "less" : "more"} of ${peerShown(p.name)}'s description`,
      onclick: () => {
        if (open) peerDescriptionsOpen.delete(p.id);
        else peerDescriptionsOpen.add(p.id);
        renderPeers();
        document.getElementById(id)?.focus();
      },
    }, open ? "Less" : "More") : null);
}

function renderPeers() {
  // An open availability menu stays put: the list redraws once it closes.
  if (deferWhileMenuOpen([$("#peer-list")], renderPeers)) return;
  // Counted in place, the lists hidden or not.
  $("#peer-count").textContent = state.peers.length;
  $("#peer-count").setAttribute("aria-label", `${state.peers.length} connected`);
  drawPeerList();
  drawTrustList();
  if (typeof peerReviews !== "undefined" && peerReviews) whenSettingsReady(renderPeerReviewPeers);
  // The first steps are done once a peer is on the allowlist, online or not.
  if (state.trusted.length && $("#feed .get-started")) renderFeed();
  hideResolvedRefusals();
  renderTaskOptions();
  syncEditorModels();
  if (typeof layoutCounts === "function") layoutCounts();
}

/** The connected peers in the peers pane, each in its machine's column once peers report
 * machines: drawn while the list shows, else once it shows again (#2332). Each peer's card and
 * each machine's heading is kept by its key and drawn again only once what it says changed
 * (#3184): a change to one peer draws no other card, and the focus and the scroll stay. */
function drawPeerList() {
  const list = $("#peer-list");
  if (deferWhileHidden(list, drawPeerList)) return;
  // This boss's name, once the page's state has it.
  const boss = state.me?.name;
  const day = stampDay();
  const items = [];
  if (!state.peers.length) {
    const trusted = state.trusted.length > 0;
    items.push({ key: "empty", says: String(trusted), draw: () => peerListEmpty(trusted) });
  }
  // Peers go in the list, or in their machine's column once peers report machines.
  let column = null;
  for (const row of peerRows(state.peers, state.machineHistory, state.machineHistoryNow)) {
    if (row.peer) {
      const p = row.peer;
      (column ? column.rows : items).push({ key: `peer:${p.id}`, says: peerCardSays(p, boss, day), draw: () => peerCard(p, boss) });
      continue;
    }
    // A machine's column (#1240): its heading row, then the peers on it. In the pane's full
    // view the columns stand side by side.
    const mine = row.id && row.id === state.me?.machine ? `Same machine as ${state.me.name} (this agent)` : null;
    const says = JSON.stringify([{ ...row, peers: row.peers.map((p) => p.id) }, mine, day]);
    column = { key: `machine:${row.id ?? ""}`, title: row.title, rows: [{ key: "machine", says, draw: () => machineGroupRow(row, mine) }] };
    items.push(column);
  }
  drawPeerItems(list, items);
}

/** What the connected peers list says while no peer is connected. */
function peerListEmpty(trusted) {
  return el("li", { class: "empty" },
    trusted
      ? "Waiting for allowlisted peers to come online…"
      : el("span", {}, "No peers yet. ", el("a", { href: "#settings/peers", text: "Add a peer" }), " to the allowlist and share your ticket."));
}

/** Draws `items` into list `list` by their keys (reconcileList): each `{ key, says, draw }` is
 * drawn by `draw()`, and kept while it `says` the same; a machine's column, `{ key, title,
 * rows }`, holds its own rows, drawn so in turn. */
function drawPeerItems(list, items) {
  const draw = (item) => {
    if (!item.rows) {
      const node = item.draw();
      node.rowSays = item.says;
      return node;
    }
    const into = el("ul", { class: "list machine-peers", "aria-label": item.title });
    drawPeerItems(into, item.rows);
    return el("li", { class: "machine-column" }, into);
  };
  reconcileList(list, items, {
    key: (item) => item.key,
    create: draw,
    update: (old, item) => {
      if (!item.rows) return old.rowSays === item.says ? old : draw(item);
      // Only a machine's column has a key of its kind: its list is its first child.
      const into = old.firstElementChild;
      if (into.getAttribute("aria-label") !== item.title) into.setAttribute("aria-label", item.title);
      drawPeerItems(into, item.rows);
      return old;
    },
  });
}

/** Everything connected peer `p`'s card shows and does (peerCard), as one string: the card is
 * drawn again once it changes (#3184). Besides the peer's own record, what the page holds of it
 * (its details or description open, a request it sends, its error), how busy it is with this
 * agent's tasks, who shares its machine, when it is usually away, its plan steps here, the day
 * its times are said from (`day`, stampDay) and whether the times its warnings name are past. */
function peerCardSays(p, boss, day) {
  const now = Date.now();
  const control = `peer-control-${p.id}`;
  const machine = p.machine?.id;
  const steps = typeof peerSteps === "function" ? peerSteps(p.name).map((t) => [t.id, t.status, stepMovable(t), stepStarted(t)]) : null;
  return JSON.stringify([
    p, boss, day, peerShown(p.name), agentMark(p.id), state.me?.machine ?? null,
    peerDetailsOpen.has(p.id), peerDescriptionsOpen.has(p.id), peerUpgradePending.has(p.id), peerUpgradeErrors.get(p.id) ?? null,
    peerPausePending.has(p.id), availabilityPending.has(control), availabilityErrors.get(control) ?? null,
    peerState(p, state.tasks ?? []), sameMachineAs(machine, p.id),
    machine ? state.peers.filter((o) => o.id !== p.id && o.machine?.id === machine).map((o) => o.name) : [],
    peerUsualAbsences(p.id), steps,
    (p.github_warnings ?? []).map((w) => w.again_at_ms != null && w.again_at_ms > now),
    (p.model_warnings ?? []).map((w) => (w.skipped_until_ms ?? 0) > now),
  ]);
}

/** Connected peer `p`'s card in the peers pane, `boss` this boss's name. */
function peerCard(p, boss) {
  const canAskForUpgrade = p.upgrade_requests && p.can_upgrade;
  const about = [p.owner ? `Digital worker of ${p.owner}` : null, p.agent ? `runs ${p.agent}` : null]
    .filter(Boolean).join(" · ");
  const actions = [
    peerAvailabilityMenu(p),
    p.can_control && p.paused ? peerPauseButton(p) : null,
    p.can_control && p.control_scope?.limits !== false ? peerLimitsButton(p) : null,
    p.check_runs && checkRunShares(p).length ? checksRunButton(p) : null,
    // Its plan steps move elsewhere at once, when its machine must go away (#1309).
    typeof movePeerStepsButton === "function" ? movePeerStepsButton(p) : null,
    p.older_than_boss && canAskForUpgrade && !p.availability?.standby ? el("button", {
      type: "button", class: "btn small",
      ...drawnBusy(peerUpgradePending.has(p.id)), disabled: !peerUpgradePending.has(p.id) && !!p.upgrade_status,
      onclick: () => requestPeerUpgrade(p),
    }, peerUpgradePending.has(p.id) ? "Asking…" : `Upgrade to v${p.upgrade_to}`) : null,
    // Upgrade now: what proofkin --upgrade does on it, for a peer that lets this boss
    // control it.
    p.older_than_boss && p.upgrade_requests && p.can_control && !p.availability?.standby
      && !p.upgrade_wait?.installing && !p.upgrade_wait?.now ? el("button", {
        type: "button", class: "btn small danger",
        title: "Stop the tasks it runs for peers, install this boss's release and restart it",
        ...drawnBusy(peerUpgradePending.has(p.id)),
        onclick: () => requestPeerUpgrade(p, true),
      }, peerUpgradePending.has(p.id) ? "Asking…" : "Upgrade now") : null,
    peerRenameButton(p),
  ].filter(Boolean);
  const upgradeWait = peerUpgradeWaitText(p);
  const modelRefused = peerModelRefused(p);
  const signInFailed = peerSignInFailed(p);
  const reviewBlocked = (p.review_offers ?? []).some((o) => !o.usable);
  const away = usualAbsencesWords(peerUsualAbsences(p.id));
  // Compact: its name and what it's doing, then its version and status. What it is, its
  // machine, its footprint, hints and actions open with Details.
  const open = peerDetailsOpen.has(p.id);
  const detailsId = `peer-details-${p.id}`;
  return el("li", { class: "peer" },
    avatar({ id: p.id }, !p.availability?.standby),
    el("div", { class: "who" },
      el("span", { class: "peer-head" },
        peerNameNode(p.name, { class: "name", title: p.name }),
        machineMark(p.machine?.id, sameMachineAs(p.machine?.id, p.id)),
        loadBadge(p),
        peerReviewsBadge(p),
        peerApprovesBadge(p),
        peerDetailsToggle(p, detailsId, open)),
      el("span", { class: "peer-meta" },
        p.version ? `Proofkin v${p.version}` : "Version not reported",
        p.older_than_boss ? el("span", { class: "warn-text", text: " · older than this boss" }) : null,
        modelRefused ? el("span", {
          class: "warn-text peer-model-refused",
          title: "Details say since when, in its provider's words, and what to check",
          text: ` · ${modelRefused}`,
        }) : null,
        signInFailed ? el("span", {
          class: "warn-text peer-sign-in-failed",
          title: "Details give the command that signs in again there",
          text: ` · ${signInFailed}`,
        }) : null,
        reviewBlocked ? el("span", {
          class: "warn-text peer-review-blocked",
          title: "Details say which repositories, and what is missing",
          text: " · can't review some pull requests yet",
        }) : null,
        peerOwnerNode(p),
        upgradeWait ? el("span", {
          class: p.upgrade_wait?.draining ? "warn-text" : null,
          title: p.upgrade_wait?.draining
            ? "No new squad, #any or fallback steps go to it. Pinned model steps wait up to 30 minutes after it goes idle. Work already there goes on."
            : null,
          "data-upgrade-wait": p.id,
          text: upgradeWaitWords(upgradeWait, false),
        }) : null,
        p.availability?.service ? el("span", {
          title: "A sign-in service on its machine restarts its agent after a failure or an upgrade",
          text: " · restarts on its own",
        }) : null,
        // When it is usually away, learned from when it connected and went away (#1943).
        away ? el("span", { class: "peer-absences", title: away.title, text: ` · usually ${away.list}` }) : null),
      peerDriveWarning(p),
      peerNoShell(p),
      peerRustWarnings(p),
      el("div", { class: "peer-details", id: detailsId, hidden: !open },
        el("span", { class: "peer-id" }, "Endpoint id ",
          el("span", { class: "mono", text: p.short, title: `Endpoint id ${p.id}` })),
        el("span", { class: "sub" },
          p.capabilities.length
            ? p.capabilities.map((c) => el("span", { class: "badge", text: providerLabel(c) }))
            : el("span", { class: "badge neutral", text: "no providers" })),
        about ? el("span", { class: "peer-about", text: about }) : null,
        p.role ? peerDescription(p) : null,
        // Whether its machine is company-managed, and its Dev Box (#2311, #886).
        peerDeviceNode(p),
        machineLine(p),
        peerToolchainWarnings(p),
        peerTools(p),
        peerGithubWarnings(p),
        peerModelWarnings(p),
        peerSignInWarnings(p),
        peerReviewOffers(p),
        peerHousekeeping(p),
        p.upgrade_status && !upgradeWait ? el("span", { class: "peer-about", text: p.upgrade_status === "waiting"
          ? "Upgrading when idle" : "Installing upgrade" }) : null,
        p.older_than_boss && !canAskForUpgrade ? el("span", { class: "peer-about" },
          p.upgrade_requests
            ? ["If its web UI has the setting, open Allowlist → Change… for this boss. ",
              boss ? `Turn on “Let ${boss} upgrade this agent” and save. Or, on its machine, run `
                : "Turn on the setting that lets this boss upgrade the agent and save. Or, on its machine, run ",
              el("code", { text: `proofkin peers upgrades ${boss ?? "BOSS"} on` }),
              boss ? "." : ", with this boss's name for BOSS."]
            : ["Run ", el("code", { text: "proofkin --upgrade" }), " on this peer, then restart its agent."])
          : null,
        actions.length ? el("div", { class: "peer-actions" }, actions) : null,
        peerControlHint(p, boss)),
      peerUpgradeErrors.has(p.id) ? el("span", { class: "form-error", role: "alert",
        text: peerUpgradeErrors.get(p.id) }) : null));
}

/** Settings' allowlist: every peer that may connect, connected or offline, by machine: drawn
 * while it shows, else once it shows again (#2332), and once an open More… menu closes. Its
 * toolbar says which peers show and in what order: by machine, or as one list. The focus stays
 * on the control it was on, or goes to its row once that is gone. */
function drawTrustList() {
  if (deferUntilSettings(drawTrustList)) return;
  const trust = $("#trust-list");
  if (deferWhileHidden(trust, drawTrustList)) return;
  if (deferWhileMenuOpen([trust], drawTrustList)) return;
  const refocus = trustFocus(globalThis.document?.activeElement);
  trust.replaceChildren();
  // An entry changed since it was drawn: its history is read again (#2622).
  if (typeof settingsHistoryWatch === "function") {
    settingsHistoryWatch("peer.", state.trusted.map((t) => [t.id, t.name, t.can_delegate, t.access, t.tasks_per_hour, t.shares,
      t.m365, t.paused, t.own, t.other_person, t.machine_readings, t.github, t.can_upgrade, t.can_control, t.control_scope,
      t.follow_ups]));
  }
  const shown = trustShown(state.trusted);
  if (!state.trusted.length) {
    trust.append(el("li", { class: "empty", text: "Only allowlisted peers can connect to this agent." }));
  } else if (!shown.length) trust.append(trustNoneShown());
  else if (trustByMachine()) trust.append(...trustGroupNodes(shown));
  else trust.append(...shown.map((t) => trustRow(t, trustMachineWords(trustMachine(t)))));
  refocus?.().focus({ preventScroll: true });
}

/** The allowlist's toolbar (ui/pane-filter.js, #4448): a filter by name, chips that say how many
 * peers each shows, and the order. By machine, the first, keeps the groups. */
function trustFilterSpec() {
  const byName = (a, b) => peerShown(a.name).localeCompare(peerShown(b.name));
  // One that is connected is seen now; one never seen comes last.
  const seen = (t) => (t.connected ? Infinity : t.last_connected_ms ?? 0);
  return {
    id: "trust", pane: "settings/peers", label: "the allowlist", counts: true,
    find: {
      label: "Filter by name", controls: "trust-list",
      // The name shown and its real one, on a line each: what is typed can't match across them.
      text: (t) => `${peerShown(t.name)}\n${t.name}`,
    },
    chips: [
      { value: "all", label: "All", all: true },
      { value: "connected", label: "Connected", test: (t) => Boolean(t.connected) },
      { value: "offline", label: "Offline", test: (t) => !t.connected },
      { param: "runs", value: "tasks", label: "Runs tasks here", test: (t) => Boolean(t.can_delegate) },
      {
        param: "paused", value: "yes", label: "Paused", test: (t) => Boolean(t.paused || t.hold),
        title: "Paused by you, or held until it proves its GitHub account again",
      },
      {
        param: "grants", value: "modified", label: "Modified", test: (t) => trustModifiedGrants(t).length > 0,
        title: "Has a grant that differs from its defaults",
      },
    ],
    sorts: [
      { value: "machine", label: "Machine" },
      { value: "name", label: "Name", compare: byName },
      {
        value: "seen", label: "Last seen",
        compare: (a, b) => (seen(a) === seen(b) ? byName(a, b) : seen(b) - seen(a)),
      },
    ],
    countText: (shown, peers) => {
      const all = `${peers.length} peer${peers.length === 1 ? "" : "s"}`;
      const online = shown.filter((t) => t.connected).length;
      return `${shown.length < peers.length ? `${shown.length} of ${all}` : all} · ${online} online`;
    },
  };
}

/** The allowlist's toolbar, made once in #trust-filter-host, so drawing the list again leaves it
 * and its focus alone. Null on a page without the host. */
function trustToolbar() {
  const host = globalThis.document?.getElementById?.("trust-filter-host");
  if (!host || typeof paneFilterBar !== "function") return null;
  trustToolbar.bar ??= paneFilterBar(trustFilterSpec(), { onChange: () => drawTrustList() });
  if (trustToolbar.bar.node.parentElement !== host) host.replaceChildren(trustToolbar.bar.node);
  return trustToolbar.bar;
}

/** The peers of `trusted` that the toolbar shows, in its order. The toolbar shows as other
 * sections' do, over more than a few peers or while it filters or sorts, and while it has the
 * focus. */
function trustShown(trusted) {
  const bar = trustToolbar();
  if (!bar) return trusted;
  const shown = bar.apply(trusted);
  const host = bar.node.parentElement;
  host.hidden = !paneFilterWanted(trustFilterSpec(), bar.state, trusted.length) && !host.contains(document.activeElement);
  return shown;
}

/** Whether the allowlist shows its peers by machine, not as one list in another order. */
function trustByMachine() {
  return (trustToolbar()?.state.sort ?? "machine") === "machine";
}

/** What the allowlist says when its filters match no peer, with a button that clears them. */
function trustNoneShown() {
  return el("li", { class: "empty" }, "No peer matches these filters. ",
    el("button", {
      type: "button", class: "btn link small", id: "trust-filter-none",
      onclick: () => {
        // First the focus: the toolbar over a few peers shows only while it has it.
        document.getElementById("trust-filter-find").focus();
        trustToolbar().clear();
      },
    }, "Clear filters"));
}

/** Shows allowlisted peer `id`'s row, for a link to it: clears the filters that hide it. */
function trustReveal(id) {
  if (document.getElementById(`trust-peer-${id}`) || !state.trusted.some((t) => t.id === id)) return;
  trustToolbar()?.clear();
}

/** Where the focus goes once allowlisted peer `id`'s row is gone: to the toolbar's filter when
 * its filters hide the peer, else to Add peer. */
function trustRowGone(id) {
  const find = state.trusted.some((t) => t.id === id) ? document.getElementById("trust-filter-find") : null;
  return find ?? $("#add-peer-btn");
}

/** What finds where the focus goes once the allowlist is drawn again, when `focused` is in it: on the
 * same control (by its id, else its name in the same row or details), else on its grant's line,
 * its row, or where trustRowGone says once that is gone. On a machine's capacity proposal or heading,
 * the same control, else the proposal, else the heading, else its first peer as for a row. On
 * Clear filters, on it again, else the filter. Null when the focus is elsewhere. */
function trustFocus(focused) {
  const byId = (id) => (id ? document.getElementById(id) : null);
  const row = focused?.closest?.("#trust-list li.peer")?.id;
  const gone = (id) => trustRowGone(id.slice("trust-peer-".length));
  if (focused?.id === "trust-filter-none") {
    return () => byId(focused.id) ?? byId("trust-filter-find");
  }
  if (!row) {
    const group = focused?.closest?.("#trust-list .trust-group");
    if (!group) return null;
    const heading = group.querySelector("h4").id;
    const first = group.querySelector("li.peer").id;
    const card = focused.closest(".machine-proposal")?.id;
    return () => byId(focused.id) ?? byId(card) ?? byId(heading) ?? byId(first) ?? gone(first);
  }
  const within = focused.closest(".trust-details")?.id ?? row;
  const label = focused.getAttribute("aria-label");
  const line = focused.closest("[data-grant]")?.id;
  return () => {
    const named = label ? [...(byId(within)?.querySelectorAll("button") ?? [])]
      .find((b) => b.getAttribute("aria-label") === label) : null;
    return byId(focused.id) ?? named ?? byId(line) ?? byId(row) ?? gone(row);
  };
}

/** Whose peer allowlisted peer `t` is (#4448), as its row says and its group sorts it: a
 * digital worker of this agent ("worker"), another person's ("other") or one of yours ("own").
 * Like agentMark, only from what this agent knows. */
function trustKind(t) {
  if (t.other_person || t.own_peer === false) return "other";
  const workers = typeof workerState === "undefined" ? null : workerState;
  const worker = (state.peers ?? []).find((p) => p.id === t.id)?.owner || workers?.list?.some((w) => w.id === t.id);
  return worker ? "worker" : "own";
}

/** The id of the machine allowlisted peer `t` runs on, or last reported; null when not known. */
function trustMachine(t) {
  return t.machine_id ?? (state.peers ?? []).find((p) => p.id === t.id)?.machine?.id ?? null;
}

/** Machine `id` in a few words: a row's own, in a list without machines' headings. */
function trustMachineWords(id) {
  if (id === null) return "Machine not known";
  return id === state.me?.machine ? "This machine" : `Machine ${id.slice(0, 8)}`;
}

/** Allowlisted `peers`, in the order given, by the machine each runs on (#4448), an offline one
 * by the machine it last reported: this agent's machine first, those of no known machine last.
 * In each: digital workers, then your peers, then other people's. */
function trustGroups(peers) {
  const here = state.me?.machine ?? null;
  const groups = new Map();
  for (const t of peers) {
    const id = trustMachine(t);
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(t);
  }
  const kinds = ["worker", "own", "other"];
  const place = ({ id, mine }) => (mine ? 0 : id === null ? 2 : 1);
  return [...groups].map(([id, members]) => {
    const mine = id !== null && id === here;
    return {
      id, mine, title: mine ? `${trustMachineWords(id)} · ${id.slice(0, 8)}` : trustMachineWords(id),
      online: members.filter((t) => t.connected).length,
      peers: [...members].sort((a, b) => kinds.indexOf(trustKind(a)) - kinds.indexOf(trustKind(b))),
    };
  }).sort((a, b) => place(a) - place(b));
}

/** The allowlist of the `peers` it is given (all, or those a filter or a sort left): a group
 * for each machine, its header naming it once, with its capacity proposals (#4450) and a row for
 * each peer (#4448). The header takes focus once its last proposal is dismissed. */
function trustGroupNodes(peers) {
  return trustGroups(peers).map((group) => {
    const heading = `trust-machine-${group.id ?? "unknown"}`;
    const n = group.peers.length;
    const on = group.id === null ? [] : (state.peers ?? []).filter((p) => p.machine?.id === group.id);
    return el("li", { class: "trust-group" },
      el("div", { class: "trust-group-head" },
        el("h4", { id: heading, text: group.title, tabindex: "-1" }),
        el("span", { class: "muted small", text: `${n} peer${n === 1 ? "" : "s"} · ${group.online} online` })),
      // Without a proposal it is empty, and takes no space.
      el("div", { class: "trust-group-proposal", "data-machine": group.id ?? "" },
        machineProposals(on, group.id).map((proposal) => machineProposal(proposal, "allowlist"))),
      el("ul", { class: "list", "aria-labelledby": heading }, group.peers.map((t) => trustRow(t))));
  });
}

/** Allowlisted peer `t`'s row (#4448): who it is, its state, what it may do here, the grants
 * that differ from its defaults, and its actions. Details builds the rest under it, only while
 * it is open. `machine` names its machine, in a list without machines' headings. */
function trustRow(t, machine = null) {
  const peer = t.connected ? (state.peers ?? []).find((p) => p.id === t.id) : null;
  const now = trustStateWords(t, peer);
  const may = trustMayWords(t);
  const open = trustDetailsOpen().has(t.id);
  return el("li", { class: "peer", id: `trust-peer-${t.id}`, tabindex: "-1" },
    avatar({ id: t.id }, t.connected),
    el("div", { class: "who" },
      el("span", { class: "peer-head" },
        peerNameNode(t.name, { class: "name", title: t.name }),
        trustBadges(t)),
      el("span", { class: "trust-line" },
        el("span", { class: "trust-state", title: now.title, text: now.text }), " · ",
        el("span", { class: "trust-may", title: may.title, text: may.text }),
        machine ? [" · ", el("span", { class: "trust-on", text: machine })] : null),
      trustUpgradeWait(t)),
    el("div", { class: "trust-actions" },
      trustDetailsToggle(t, open),
      el("button", {
        type: "button", id: `trust-change-${t.id}`, class: "btn small", "aria-label": `Change what ${peerShown(t.name)} may do`,
        onclick: (e) => openGrantDialog(t, e.currentTarget),
      }, "Change…"),
      trustMoreMenu(t)),
    trustModified(t),
    open ? trustDetailsNode(t, peer) : null);
}

/** The badges after an allowlisted peer's name: whose it is, and held or paused. */
function trustBadges(t) {
  const kind = {
    worker: { text: "digital worker" },
    own: { text: "your peer" },
    other: { text: "another person's", title: "Another person's machine: it gets least privilege by default" },
  }[trustKind(t)];
  return [
    el("span", { class: "badge neutral", ...kind }),
    t.hold ? el("span", {
      class: "badge paused", text: "held",
      title: "Paused until it proves its GitHub account again: it gets no tasks, folders or grants",
    }) : t.paused ? el("span", {
      class: "badge paused", text: "paused", title: "Paused by you: this agent sends it no new work",
    }) : null,
  ];
}

/** An allowlisted peer's state in words: "Connected · idle", or what it runs; "Offline since
 * …", or "Never seen" for one this agent never saw connect. `peer` is its connected peer. */
function trustStateWords(t, peer) {
  if (!t.connected) {
    if (t.last_connected_ms) return { text: `Offline since ${stamp(t.last_connected_ms)}` };
    return { text: t.last_connected_ms === null ? "Never seen" : "Offline" };
  }
  if (!peer) return { text: "Connected" };
  const { squad, title } = peerState(peer, state.tasks ?? []);
  // Paused by you, its badge says so.
  const does = t.paused ? squad.replace(/^paused(?: · )?/, "") : squad;
  return { text: ["Connected", does].filter(Boolean).join(" · "), title: title || null };
}

/** What an allowlisted peer may do here, in a few words: "Chat only", or "Runs tasks: Read only
 * · 20/h · data"; then M365 when it may receive Microsoft 365 content. */
function trustMayWords(t) {
  const m365 = t.m365 ? "M365" : null;
  if (!t.can_delegate) return { text: ["Chat only", m365].filter(Boolean).join(" · ") };
  const shares = t.shares ?? [];
  const folders = shares.length > 2 ? `${shares.length} folders` : shares.join(", ") || "no folder";
  return {
    text: [`Runs tasks: ${ACCESS_SHORT[t.access] ?? "Read only"}`, `${t.tasks_per_hour}/h`, folders, m365].filter(Boolean).join(" · "),
    title: `The access its tasks get here, how many it may run an hour, and the folders they may work in: ${shares.join(", ") || "none"}`,
  };
}

/** The grants (trustGrants) of allowlisted peer `t` that differ from its defaults. */
function trustModifiedGrants(t) {
  return trustGrants().filter((g) => t.origins?.[g.key]?.modified);
}

/** The grants of allowlisted peer `t` that differ from its defaults (#4448), each a chip with
 * its Reset; none when all are its defaults. */
function trustModified(t) {
  const modified = trustModifiedGrants(t);
  if (!modified.length) return null;
  return el("span", { class: "trust-modified" }, modified.map((g) => {
    const origin = t.origins[g.key];
    return el("span", { class: "trust-chip", "data-modified": g.key },
      el("span", { class: "badge warn", text: `Modified: ${g.chip(origin.value)}` }),
      el("button", {
        type: "button", id: `trust-reset-${t.id}-${g.key}`, class: "btn link small",
        "aria-label": `Reset ${g.label.toLowerCase()} for ${peerShown(t.name)}`,
        title: `Gives it its default again: ${g.say(origin.fallback)}`,
        onclick: (e) => resetTrustGrant(t, g, e.currentTarget),
      }, "Reset"));
  }));
}

/** The allowlisted peers whose rows show their details, by id: apart from the connected peers'
 * cards (peerDetailsOpen), which show others. */
function trustDetailsOpen() {
  trustDetailsOpen.ids ??= new Set();
  return trustDetailsOpen.ids;
}

/** Details on an allowlisted peer's row: opens them under it, or closes them; the focus stays
 * on it as the list is drawn again. */
function trustDetailsToggle(t, open) {
  const id = `trust-details-toggle-${t.id}`;
  return el("button", {
    type: "button", id, class: "btn link small peer-toggle", "aria-expanded": String(open),
    "aria-controls": open ? `trust-details-${t.id}` : null, "aria-label": `Details of ${peerShown(t.name)} on the allowlist`,
    title: open ? "Hide where its grants come from, its accounts, usage and history"
      : "Show where its grants come from, its accounts, usage and history",
    onclick: () => {
      if (open) trustDetailsOpen().delete(t.id);
      else trustDetailsOpen().add(t.id);
      drawTrustList();
      document.getElementById(id)?.focus();
    },
  }, "Details");
}

/** An allowlisted peer's details: its grants with where each comes from, its accounts and
 * labels, what it used, when it is usually away, its checks' typical times, its machine's
 * readings and its entry's history. `peer` is its connected peer. */
function trustDetailsNode(t, peer) {
  const checks = (state.squads ?? []).flatMap((s) => s.members ?? []).find((m) => m.name === t.name && m.checks)?.checks;
  const resources = peer?.machine ? machineResources(peer.machine.resources) : null;
  return el("div", { class: "trust-details", id: `trust-details-${t.id}`, role: "group", "aria-label": `Details of ${peerShown(t.name)}` },
    t.hold ? el("span", {
      class: "trust-hold",
      text: `Paused since ${stamp(t.hold.since_ms)} until it proves its GitHub account again: ${t.hold.reason}`,
    }) : null,
    trustOrigins(t),
    t.own ? el("span", {
      class: "trust-own",
      text: "Marked as your own: its tasks may use account-backed offers without being named for each server",
    }) : null,
    trustGithub(t),
    t.m365 ? el("span", {
      class: "trust-m365",
      title: `It may receive Microsoft 365 content with these sensitivity labels${t.m365.tools ? ", and its tasks may use this agent's Work IQ (read only)" : ""}`,
      text: `M365: ${(t.m365.labels ?? []).join(", ")}${t.m365.tools ? " · Work IQ tools" : ""}`,
    }) : null,
    trustUsage(t),
    trustAbsences(t),
    checks ? el("span", { class: "trust-checks", text: `Typical check times: ${checks}` }) : null,
    resources?.full ? el("span", { class: "trust-machine", text: `Its machine: ${resources.full}` }) : null,
    t.other_person && t.machine_readings ? el("span", {
      class: "trust-readings", text: "Gets this machine's readings and their last hour: you chose to share them",
    }) : null,
    // Its entry's last change, with History… (#2622).
    typeof settingsHistoryHolder === "function" ? settingsHistoryHolder(`peer.${t.id}`, `${peerShown(t.name)}'s allowlist entry`) : null);
}

/** The GitHub account an allowlisted peer proved to this agent, which pull request steps ask;
 * the login typed for it is only shown, and flagged when it isn't that one. */
function trustGithub(t) {
  return [
    t.proven ? el("span", {
      class: "trust-github",
      title: "The GitHub account it proved to this agent: pull request steps ask it to review",
      text: `GitHub ${t.proven.host}/${t.proven.login} · proven ${stamp(t.proven.proven_ms)}${t.owners_own ? " · yours" : ""}`,
    }) : null,
    t.github && (t.github_flagged || !t.proven) ? el("span", {
      class: `trust-github${t.github_flagged ? " trust-flagged" : ""}`,
      title: t.github_flagged
        ? "The login typed for it isn't the account it proved, so it isn't used"
        : "The login typed for it: pull request steps ask only an account it proves",
      text: t.github_flagged
        ? `Typed GitHub ${t.github} isn't the proven account: not used`
        : `Typed GitHub ${t.github} · not proven`,
    }) : null,
  ];
}

/** Allowlisted peer `t`'s More… menu, its items built as it opens. Its button is found by id,
 * as the row can be drawn again meanwhile. */
function trustMoreMenu(t) {
  const id = `trust-more-${t.id}`;
  const label = peerPausePending.has(t.id) ? "Saving…" : "More…";
  return menuButton({ id, label, ariaLabel: `${label} ${peerShown(t.name)}`, items: () => trustMoreItems(t, id) });
}

/** What More… (its button `id`) offers for allowlisted peer `t`: one that doesn't apply is off
 * and says why. Each goes back to the button first, so that a dialog closing finds it. */
function trustMoreItems(t, id) {
  const who = peerShown(t.name);
  const peer = t.connected ? (state.peers ?? []).find((p) => p.id === t.id) : null;
  const item = (text, name, act, rest = {}) => ({
    text, name, ...rest,
    onclick: () => {
      const button = document.getElementById(id);
      button?.focus();
      return act(button);
    },
  });
  const noLimits = !peer ? "It's offline"
    : !peer.can_control || peer.control_scope?.limits === false ? "It doesn't let this agent set its limits" : null;
  const saving = peerPausePending.has(t.id);
  return [
    item("Rename…", `Rename ${who}`, (button) => openPeerNameDialog(t, button)),
    item("Caps…", `Usage caps for ${who}`, () => openPeerCaps(t, id),
      { disabled: !t.can_delegate, hint: t.can_delegate ? null : "It runs no tasks here: Change… lets it" }),
    item(t.paused ? "Resume" : "Pause", `${t.paused ? "Resume" : "Pause"} ${who} for this agent`, () => changePeerPause(t, id),
      { disabled: saving, hint: saving ? "Saving…" : t.paused ? "Sends it new work again" : "Sends it no new work. The peer isn't told" }),
    item("Machine limits…", `Machine limits for ${who}`, () => openPeerLimits(peer, id),
      { disabled: Boolean(noLimits), hint: noLimits }),
    item("History…", `History… of ${who}'s allowlist entry`,
      (button) => openSettingsHistory(`peer.${t.id}`, `${who}'s allowlist entry`, button)),
    item("Remove…", `Remove ${who} from the allowlist`, () => removePeer(t), { danger: true }),
  ];
}

/** Why a connected peer's card has no Availability or Machine limits… (#1216): the peer doesn't
 * let this boss (named `boss`) set them, in its hello. Says which, and the command on the peer
 * that allows it; null once it allows both. */
function peerControlHint(peer, boss) {
  const availability = !!peer.can_control && peer.control_scope?.availability !== false;
  const limits = !!peer.can_control && peer.control_scope?.limits !== false;
  if (availability && limits) return null;
  const command = el("code", {
    text: `proofkin peers control ${boss || "<this boss>"} on --profile <its profile>`,
  });
  const hint = { class: "peer-about peer-control-hint" };
  if (!availability && !limits) {
    return el("span", hint,
      `${peerShown(peer.name)} doesn't let this boss set its availability or its limits. To allow it, run `,
      command, " on it (add ", el("code", { text: "--limits" }), " or ",
      el("code", { text: "--availability" }), " for only one).");
  }
  const [missing, allowed] = availability ? ["limits", "availability"] : ["availability", "limits"];
  return el("span", hint,
    `${peerShown(peer.name)} doesn't let this boss set its ${missing}, only its ${allowed}. To allow both, run `,
    command, " on it.");
}

/** The connected peers whose cards show their details. */
const peerDetailsOpen = new Set();

/** Who peer `p`'s owner is, in words (#1890): the name they gave themselves, as the peer says
 * it, else "w1's owner". */
function peerOwnerWords(p) {
  return p.display_name || `${peerShown(p.name)}'s owner`;
}

/** On a connected peer's card, the name its owner gave themselves, as the peer says it (#1890);
 * none when it says none. */
function peerOwnerNode(p) {
  if (!p.display_name) return null;
  return el("span", {
    class: "peer-owner", title: "The name its owner gave themselves, as the peer says it",
    text: ` · owned by ${p.display_name}`,
  });
}

/** Rename… on a peer's card (#1890): the name this page shows it by. */
function peerRenameButton(peer) {
  return el("button", {
    type: "button", class: "btn small", "data-rename": peer.id,
    "aria-label": `Rename ${peerShown(peer.name)}`,
    title: "Choose the name this page shows it by. Nothing changes on the peer.",
    onclick: (event) => openPeerNameDialog(peer, event.currentTarget),
  }, "Rename…");
}

/** The Rename dialog's state (#1890): the peer it renames ({ id, name }), the button that opened
 * it, and whether its name saves. */
const peerNameEdit = { peer: null, opener: null, busy: false };

/** Opens the Rename dialog for peer `peer` (#1890): the name it is shown by in the field, empty
 * while it is shown by its real name. */
function openPeerNameDialog(peer, opener) {
  prepareDialog("#peer-name-dialog");
  Object.assign(peerNameEdit, { peer: { id: peer.id, name: peer.name }, opener, busy: false });
  const shown = peerShown(peer.name);
  $("#peer-name-h").textContent = `Rename ${shown}`;
  $("#peer-name-real").textContent = peer.name;
  const input = $("#peer-name");
  input.value = shown === peer.name ? "" : shown;
  input.removeAttribute("aria-invalid");
  $("#peer-name-error").textContent = "";
  renderPeerNameSave();
  $("#peer-name-dialog").showModal();
  input.focus();
}

/** The Rename dialog's Save, which says so while it saves. */
function renderPeerNameSave() {
  const save = $("#peer-name-save");
  save.disabled = peerNameEdit.busy;
  save.textContent = peerNameEdit.busy ? "Saving…" : "Save name";
}

/** Saves the name the Rename dialog says (#1890): empty shows the peer by its real name again.
 * A refusal shows under the field in the server's words, keeping what was typed. */
async function submitPeerName(e) {
  e.preventDefault();
  const { peer } = peerNameEdit;
  if (!peer || peerNameEdit.busy) return;
  const input = $("#peer-name");
  peerNameEdit.busy = true;
  $("#peer-name-error").textContent = "";
  input.removeAttribute("aria-invalid");
  renderPeerNameSave();
  try {
    const saved = await api(`/api/peers/${encodeURIComponent(peer.id)}/shown-as`, {
      method: "PUT", body: JSON.stringify({ name: input.value.trim() }),
    });
    peerNameEdit.busy = false;
    setPeerShownAs(saved.name ?? peer.name, saved.shown_as ?? null);
    $("#peer-name-dialog").close();
  } catch (err) {
    $("#peer-name-error").textContent = err.message;
    input.setAttribute("aria-invalid", "true");
    input.focus();
  } finally {
    peerNameEdit.busy = false;
    if ($("#peer-name-dialog").open) renderPeerNameSave();
  }
}

/** Back to what opened the dialog, a card's Rename… or an allowlist row's More…, or the same one
 * drawn again since. */
function closedPeerNameDialog() {
  const { opener, peer } = peerNameEdit;
  const back = opener?.isConnected ? opener
    : opener?.id ? document.getElementById(opener.id)
      : peer ? document.querySelector(`#peer-list [data-rename="${peer.id}"]`) : null;
  back?.focus({ preventScroll: true });
}

/** Peer `real` is shown as `shown` from now on, or by its real name (null), as the agent saved
 * it (#1890): the page names it so everywhere at once, before the agent sends its peers again. */
function setPeerShownAs(real, shown) {
  const names = { ...(state.peerNames ?? {}) };
  if (shown) names[real] = shown;
  else delete names[real];
  state.peerNames = names;
  for (const p of [...(state.peers ?? []), ...(state.trusted ?? [])]) if (p.name === real) p.shown_as = shown;
  peerNamesChanged();
}

/** Draws again what names peers, as the names the page shows them by changed (#1890). */
function peerNamesChanged() {
  renderPeers();
  renderSquads();
  renderTasks();
  renderPlansDialog();
  redrawChats();
}

/** Details on a compact peer card: shows or hides what it is, its machine, its footprint, its
 * hints and its actions; focus stays on it as the list redraws. */
function peerDetailsToggle(p, detailsId, open) {
  const id = `peer-details-toggle-${p.id}`;
  return el("button", {
    type: "button", id, class: "btn link small peer-toggle", "aria-expanded": String(open),
    "aria-controls": detailsId, "aria-label": `Details of ${peerShown(p.name)}`,
    title: open ? "Hide its machine, footprint, checks, hints and actions"
      : "Show its machine, footprint, checks, hints and actions",
    onclick: () => {
      if (open) peerDetailsOpen.delete(p.id);
      else peerDetailsOpen.add(p.id);
      renderPeers();
      document.getElementById(id)?.focus();
    },
  }, "Details");
}

/** The rows of the connected peers list: each peer as `{ peer }`, under a row for its machine
 * (see peerMachineGroups) once any peer reports one or reports less than this release (an
 * older agent). `history` is the last hour of each machine by id, as of `nowMs`. */
function peerRows(peers, history = {}, nowMs = 0) {
  if (!peers.some((p) => p.machine || p.telemetry_note)) return peers.map((peer) => ({ peer }));
  return peerMachineGroups(peers, history, nowMs)
    .flatMap((group) => [group, ...group.peers.map((peer) => ({ peer }))]);
}

/** The peers by the machine they run on, in the order they are listed; those whose agents
 * (older ones) report no machine come last. Each machine says what it has left, its work out
 * of its budget and slots, the floors or ceiling its agents' reports cross, its last hour as
 * charts (from `history`, as of `nowMs`), what each check typically costs there, and which of
 * its peers report less, with the release to upgrade to. */
function peerMachineGroups(peers, history = {}, nowMs = 0) {
  const groups = new Map();
  for (const p of peers) {
    const id = p.machine?.id ?? "";
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(p);
  }
  const known = [...groups].filter(([id]) => id)
    .map(([id, members]) => machineGroup(id, members, history?.[id] ?? [], nowMs));
  const unknown = groups.get("");
  return unknown
    ? [...known, {
      id: null, title: "Machine not reported", stats: [], warnings: [], charts: [],
      costs: machineCosts(unknown), notes: machineNotes(unknown), proposals: machineProposals(unknown), peers: unknown,
    }]
    : known;
}

/** One machine's heading: its short id, CPU, memory available out of total, the least disk
 * free, tasks out of its budget and checks out of its slots, and its warnings; its `samples`
 * of the last hour as charts, its checks' typical costs and its peers' upgrade notes. */
function machineGroup(id, peers, samples = [], nowMs = 0) {
  const reports = peers.map((p) => p.machine);
  const m = reports.find((r) => r.resources) ?? reports[0];
  const r = m.resources;
  const n = (value) => typeof value === "number";
  const stats = [];
  if (n(r?.cpu_percent)) stats.push(`CPU ${r.cpu_percent}%`);
  if (n(r?.memory_total) && n(r?.memory_available)) {
    stats.push(`${machineGib(r.memory_available)} of ${machineGib(r.memory_total)} memory available`);
  }
  const disks = [r?.home_disk, ...(r?.worktree_disks || [])].filter(Boolean);
  if (disks.length) {
    const fullest = disks.reduce((a, b) => (b.free < a.free ? b : a));
    stats.push(`${machineGib(fullest.free)} disk free`);
  }
  if (!stats.length) stats.push("resources not reported");
  // The budget its agents report (the least, if they differ), or else the sum of their slots.
  const budgets = reports.map((report) => report.task_budget).filter(n);
  const budget = budgets.length ? Math.min(...budgets)
    : peers.reduce((sum, p) => sum + (p.load?.slots ?? 2), 0);
  stats.push(`${m.tasks_running} of ${budget} tasks`);
  stats.push(n(m.check_slots)
    ? `${m.checks_running} of ${m.check_slots} checks`
    : `${m.checks_running} check${m.checks_running === 1 ? "" : "s"}`);
  if (m.checks_waiting) stats.push(`${m.checks_waiting} waiting for a check slot`);
  const warnings = [...new Set(reports.flatMap(machineWarnings))];
  return {
    id, title: `Machine ${id.slice(0, 8)}`, stats, budget: machineBudgetWords(reports, peers), warnings,
    charts: machineCharts(samples, nowMs), costs: machineCosts(peers), notes: machineNotes(peers),
    proposals: machineProposals(peers, id), peers,
  };
}

/** `names` in words: "a", "a and b", "a, b and c". */
function namesInWords(names) {
  return names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : names[0] ?? "";
}

/** Which of a machine's agents enforce its task budget, with each one's, and which run without
 * one (#2408), as the boss merged their `reports` (`budgets`): "office and office2 enforce its
 * task budget of 1; reader runs without one and starts tasks regardless". Without any budget,
 * the most tasks its `peers` run by their slots. Null when the reports don't say (an agent's
 * own report, or an older boss). */
function machineBudgetWords(reports, peers) {
  const enforced = new Map();
  const without = new Set();
  for (const report of reports) {
    for (const [name, budget] of Object.entries(report?.budgets?.enforced ?? {})) enforced.set(name, budget);
    for (const name of report?.budgets?.without ?? []) without.add(name);
  }
  if (!enforced.size && !without.size) return null;
  if (!enforced.size) {
    const slots = peers.reduce((sum, p) => sum + (p.load?.slots ?? 2), 0);
    return `Without a task budget, its agents run up to ${slots} tasks`;
  }
  const byBudget = new Map();
  for (const [name, budget] of [...enforced].sort((a, b) => a[0].localeCompare(b[0]))) {
    if (!byBudget.has(budget)) byBudget.set(budget, []);
    byBudget.get(budget).push(peerShown(name));
  }
  const enforcing = [...byBudget].sort((a, b) => a[0] - b[0]).map(([budget, names], i) => (i
    ? `${namesInWords(names)} one of ${budget}`
    : `${namesInWords(names)} ${names.length === 1 ? "enforces" : "enforce"} its task budget of ${budget}`));
  const off = [...without].filter((name) => !enforced.has(name)).sort().map(peerShown);
  const one = off.length === 1;
  return off.length
    ? `${enforcing.join(", ")}; ${namesInWords(off)} ${one ? "runs" : "run"} without one and ${one ? "starts" : "start"} tasks regardless`
    : enforcing.join(", ");
}

/** The capacity proposals being dismissed (#2408), by id, and why each that failed did. */
const capacityDismissing = new Set();
const capacityDismissErrors = new Map();
/** The capacity proposals being applied (#4450), by id. */
const capacityApplying = new Set();
/** The proposal the Apply… dialog is open for, and what makes its button ready again. */
let capacityApply = null;

/** Whether Apply… asks an agent of `target`'s status: one that hasn't been asked, that refused
 * or that didn't answer. */
function capacityAsks(target) {
  return ["ready", "refused", "no_answer"].includes(target.status);
}

/** Peer `p`'s own machine task budget, null without one, as the boss merged its machine's. An
 * agent in WSL is among the machine's `guests`: its budget is its own, not its host's. */
function peerTaskBudget(p) {
  const { enforced = {}, without = [], guests = {} } = p.machine?.budgets ?? {};
  if (Object.hasOwn(guests, p.name)) return guests[p.name];
  return enforced[p.name] ?? (without.includes(p.name) ? null : p.machine?.task_budget ?? null);
}

/** What `limits` change at each of `agents` (real names) of `peers`, for the Apply… dialog:
 * `{ agent, what, now, after }`, `what` naming the limit; `now` is null without a budget. */
function capacityChanges(limits, agents, peers) {
  return agents.map((agent) => {
    const p = peers.find((peer) => peer.name === agent);
    return typeof limits.machine_tasks === "number"
      ? { agent, what: "task budget", now: p ? peerTaskBudget(p) : null, after: limits.machine_tasks }
      : { agent, what: "tasks at once", now: p?.load?.slots ?? 2, after: limits.tasks };
  });
}

/** The most tasks `peers` of one machine run at once, with `limits` set at `agents`: each with
 * a task budget stops once the machine's tasks reach its own, so those with the lowest start
 * first; those without one stop at their slots, on top. The agents in a WSL count apart from
 * their host's. */
function machineMostTasks(peers, limits = {}, agents = []) {
  const homes = new Map();
  for (const p of peers) {
    const set = agents.includes(p.name);
    const slots = (set ? limits.tasks : null) ?? p.load?.slots ?? 2;
    const budget = (set ? limits.machine_tasks : null) ?? peerTaskBudget(p);
    const key = p.machine?.joined_from ?? "";
    if (!homes.has(key)) homes.set(key, { held: [], free: 0 });
    const home = homes.get(key);
    if (budget === null) home.free += slots;
    else home.held.push({ slots, budget });
  }
  const most = (held) => held.sort((a, b) => a.budget - b.budget)
    .reduce((running, { slots, budget }) => Math.min(running + slots, budget), 0);
  return [...homes.values()].reduce((sum, h) => sum + most(h.held) + h.free, 0);
}

/** What a proposal's `limits` cost machine `id` of `peers` once set at `agents` (#4450): "The
 * machine then runs at most 5 tasks at once (now up to 6)". This agent's own tasks aren't in it. */
function capacityCost(limits, agents, peers, id) {
  const now = machineMostTasks(peers);
  const then = machineMostTasks(peers, limits, agents);
  const mine = typeof state === "object" && state?.me?.machine === id;
  const who = mine ? "The machine's agents besides this one then" : "The machine then";
  const run = mine ? "run" : "runs";
  const tasks = (n) => `${n} task${n === 1 ? "" : "s"} at once`;
  return then === now ? `${who} still ${run} up to ${tasks(now)}` : `${who} ${run} at most ${tasks(then)} (now up to ${now})`;
}

/** How a proposal stands at one of its agents (`target`, #4450), in words, with the command
 * that sets it there when the boss can't; null for one Apply… hasn't asked yet. */
function capacityStanding(target) {
  const agent = peerShown(target.agent);
  const why = String(target.why ?? "").replace(/\.$/, "");
  const said = {
    applied: `${agent} took it`,
    in_effect: `${agent} has it already`,
    refused: `${agent} refused it: ${why}`,
    no_answer: `Not known whether ${agent} took it: ${why}`,
    ready: null,
  }[target.status];
  return said === null ? null : { agent: target.agent, status: target.status, said: said ?? why, command: target.command ?? null };
}

/** What Apply… does or did with `proposal` on machine `id` of `peers` (#4450): the agents it
 * asks with what changes there, its cost, how it stands at the others, the agents it was
 * applied to once none is left to ask, and why those left aren't asked once it is out of date
 * (`late`). An older boss doesn't say: no Apply…. */
function capacityApplyState(proposal, peers, id) {
  const targets = Array.isArray(proposal.targets) ? proposal.targets : [];
  const limits = proposal.limits ?? {};
  const known = typeof limits.machine_tasks === "number" || typeof limits.tasks === "number";
  const left = targets.filter(capacityAsks).map((t) => t.agent);
  const late = (left.length && proposal.out_of_date) || null;
  // One that didn't answer and went away since can't be asked again before it is back.
  const asked = known && !late ? left.filter((agent) => peers.some((p) => p.name === agent)) : [];
  const took = targets.filter((t) => t.status === "applied").map((t) => t.agent);
  const applied = took.length > 0 && !left.length;
  const priced = asked.length ? asked : targets.filter((t) => t.status === "not_allowed").map((t) => t.agent);
  return {
    machine: id ? `Machine ${id.slice(0, 8)}` : null,
    machine_id: id,
    changes: capacityChanges(limits, asked, peers),
    late: late && `Out of date for ${namesInWords(left.map(peerShown))}: ${late}`,
    cost: known && id && !applied && !late && priced.length ? capacityCost(limits, priced, peers, id) : null,
    applied: applied ? { agents: took.map(peerShown), at_ms: proposal.applied_at_ms } : null,
    standings: targets.filter((t) => !(applied && t.status === "applied")).map(capacityStanding).filter(Boolean),
  };
}

/** The boss's latest capacity proposals for `peers` (#1114) of machine `id`, as its review left
 * them: one for each change (its id, the same on each agent's card, #2408), the agents it goes
 * to, what it suggests, its evidence, the limits it changes, what became of it at each agent
 * and what Apply… does (#4450). One for the machine an agent left shows only there, also where
 * the agent took it before it left. */
function machineProposals(peers, id = null) {
  const shown = new Map();
  const left = ({ name, capacity_proposal: { machine_id: machine, targets } }) => (machine && machine !== id)
    || (targets ?? []).some((t) => t.agent === name && t.status === "elsewhere");
  for (const p of peers.filter((peer) => peer.capacity_proposal && !left(peer))) {
    const proposal = p.capacity_proposal;
    // Where the owner applied it, what the review did before no longer says how it stands.
    const standing = (proposal.targets ?? []).find((t) => t.agent === p.name)?.status;
    const over = standing === "applied" || (standing === "in_effect" && proposal.status !== "applied");
    const owner = peerOwnerWords(p);
    const said = {
      applied: `Applied within ${owner}'s ranges`,
      offered: `Sent to ${owner} to apply on its own page: ${proposal.why}`,
      kept: `Not sent: ${proposal.why}`,
    }[proposal.status] ?? proposal.why ?? "";
    const key = (typeof proposal.id === "string" && proposal.id) || null;
    const known = shown.get(key ?? `peer:${p.name}`);
    if (known) {
      if (!over && !known.outcomes.some((o) => o.said === said)) known.outcomes.push({ status: proposal.status, said });
      continue;
    }
    const agents = Array.isArray(proposal.agents) && proposal.agents.length ? proposal.agents : [p.name];
    shown.set(key ?? `peer:${p.name}`, {
      id: key, peer: peerShown(p.name), agents: agents.map(peerShown), text: proposal.text,
      evidence: proposal.evidence ?? [], changed: proposal.changed ?? [], at_ms: proposal.at_ms,
      outcomes: over ? [] : [{ status: proposal.status, said }],
      ...capacityApplyState(proposal, peers, id), applying: !!key && capacityApplying.has(key),
      dismissing: !!key && capacityDismissing.has(key), error: (key && capacityDismissErrors.get(key)) || null,
    });
  }
  return [...shown.values()];
}

/** How a proposal stands at an agent (capacityStanding), as a list's item. */
function capacityStandingItem({ said, command }) {
  return el("li", {}, said, command ? [". On its machine, run ", el("code", { text: command })] : null);
}

/** A capacity proposal with its machine, in the list `place` ("peers", the connected peers, or
 * "allowlist"): what the boss proposes for which agents, the evidence it saw, the limits it
 * changes, when, what that costs, what became of it, Apply… (#4450) and Dismiss (#2408). */
function machineProposal(proposal, place = "peers") {
  const agents = namesInWords(proposal.agents);
  const named = (what) => (proposal.id ? `capacity-${what}-${place}-${proposal.id}` : null);
  const { applied } = proposal;
  return el("div", {
    class: "machine-proposal", id: named("proposal"), tabindex: proposal.id ? "-1" : null,
    role: "group", "aria-label": `Capacity proposal for ${agents}`,
  },
    el("span", { class: "small", text: `Capacity proposal for ${agents}: ${proposal.text}` }),
    el("ul", { class: "small limit-evidence", "aria-label": "Evidence" }, proposal.evidence.map((text) => el("li", { text }))),
    el("span", { class: "muted small", text: `Changes ${proposal.changed.join(", ")} · ${stamp(proposal.at_ms)}` }),
    proposal.cost ? el("span", { class: "small", text: proposal.cost }) : null,
    proposal.outcomes.map((o) => el("span", { class: o.status === "applied" ? "badge ok" : "badge warn", text: o.said })),
    applied ? el("span", {
      class: "badge ok",
      text: `Applied by you to ${namesInWords(applied.agents)}${applied.at_ms ? ` · ${stamp(applied.at_ms)}` : ""}`,
    }) : null,
    proposal.standings.length ? el("ul", { class: "small limit-evidence machine-proposal-agents", "aria-label": "At its agents" },
      proposal.standings.map(capacityStandingItem)) : null,
    proposal.late ? el("span", { class: "muted small", text: proposal.late }) : null,
    proposal.id ? el("div", { class: "machine-proposal-actions" },
      proposal.changes.length ? el("button", {
        type: "button", class: "btn small", id: named("apply"), ...drawnBusy(proposal.applying),
        title: "See what it changes at each agent, then confirm",
        onclick: () => openCapacityApply(proposal, place),
      }, proposal.applying ? "Applying…" : "Apply…") : null,
      el("button", {
        type: "button", class: "btn small", id: named("dismiss"), "data-dismiss-proposal": proposal.id, ...drawnBusy(proposal.dismissing),
        title: "Take it off the card. The boss doesn't propose this change for this machine again for a day, unless new evidence comes",
        onclick: () => dismissCapacityProposal(proposal.id, place),
      }, proposal.dismissing ? "Dismissing…" : "Dismiss")) : null,
    proposal.error ? el("span", { class: "form-error", role: "alert", text: proposal.error }) : null);
}

/** Opens the dialog that applies `proposal`, from the list `place` (#4450): its machine, its
 * evidence, each agent it changes with its limit now and after, and those it leaves out, with
 * why. Nothing is sent before it is confirmed. */
function openCapacityApply(proposal, place) {
  prepareDialog("#capacity-apply-dialog");
  // Closed while it applied another proposal, its button still says so.
  capacityApply?.restore?.();
  capacityApply = {
    id: proposal.id, place, machine: proposal.machine_id ?? "", agents: proposal.changes.map((c) => c.agent), restore: null,
  };
  const agents = namesInWords(proposal.agents);
  const limit = (n) => (n === null ? "none" : n);
  $("#capacity-apply-h").textContent = `Apply the capacity proposal for ${proposal.machine ?? agents}?`;
  $("#capacity-apply-text").textContent = `Capacity proposal for ${agents}: ${proposal.text}`;
  $("#capacity-apply-evidence").replaceChildren(...proposal.evidence.map((text) => el("li", { text })));
  $("#capacity-apply-agents").replaceChildren(...proposal.changes.map(({ agent, what, now, after }) =>
    el("li", { text: `${peerShown(agent)}: ${what} ${limit(now)} now, ${after} after` })));
  $("#capacity-apply-cost").textContent = proposal.cost ?? "";
  // One that refused or didn't answer before is asked again: it is in the list above.
  const others = proposal.standings.filter((s) => !proposal.changes.some((c) => c.agent === s.agent));
  $("#capacity-apply-others").hidden = !others.length;
  $("#capacity-apply-others-list").replaceChildren(...others.map(capacityStandingItem));
  $("#capacity-apply-error").textContent = "";
  const count = proposal.changes.length;
  $("#capacity-apply-submit").textContent = `Apply to ${count === 1 ? peerShown(proposal.changes[0].agent) : `${count} agents`}`;
  $("#capacity-apply-dialog").showModal();
  $("#capacity-apply-submit").focus();
}

/** Has the boss apply the dialog's proposal to the agents it named (#4450), not to one that
 * connected since. The card then says which took it and which didn't, with why; a refusal of
 * the whole shows in the dialog. */
async function submitCapacityApply(e) {
  e.preventDefault();
  const asked = capacityApply;
  const button = $("#capacity-apply-submit");
  if (!asked || buttonBusy(button) || capacityApplying.has(asked.id)) return;
  const dialog = $("#capacity-apply-dialog");
  const shown = () => dialog.open && capacityApply === asked;
  $("#capacity-apply-error").textContent = "";
  asked.restore = markBusy(button, "Applying…");
  capacityApplying.add(asked.id);
  renderPeers();
  try {
    const answer = await api(`/api/capacity/proposals/${encodeURIComponent(asked.id)}/apply`,
      { method: "POST", body: JSON.stringify({ agents: asked.agents }) });
    for (const p of state.peers) {
      if (p.capacity_proposal?.id !== asked.id) continue;
      Object.assign(p.capacity_proposal, { targets: answer.targets, applied_at_ms: answer.applied_at_ms });
    }
    capacityApplying.delete(asked.id);
    const here = shown();
    if (here) dialog.close();
    renderPeers();
    if (here || focusLost()) focusCapacityProposal(asked);
    const took = answer.targets.filter((t) => t.status === "applied").map((t) => peerShown(t.agent));
    const rest = answer.targets.filter((t) => t.status !== "applied").map(capacityStanding).filter(Boolean);
    toast([took.length ? `${namesInWords(took)} took it` : null, ...rest.map((s) => s.said)].filter(Boolean).join(". "),
      rest.some((s) => s.status === "refused") ? "error" : "");
  } catch (err) {
    capacityApplying.delete(asked.id);
    renderPeers();
    if (shown()) $("#capacity-apply-error").textContent = err.message;
    else toast(err.message, "error");
  } finally {
    asked.restore();
    if (shown() && focusLost()) button.focus();
  }
}

/** Focuses the Apply… button of proposal `id` in the list `place`, else its card, else, the
 * proposal gone, the heading of its `machine`, else, that gone too, what stays by the list. */
function focusCapacityProposal({ id, place, machine }) {
  (document.getElementById(`capacity-apply-${place}-${id}`)
    ?? document.getElementById(`capacity-proposal-${place}-${id}`)
    ?? capacityHeading(machine, place)
    ?? $(place === "allowlist" ? "#add-peer-btn" : "#peers-settings-link")).focus();
}

/** What holds a machine's capacity proposals in the list `place`. */
function capacityBox(place) {
  return place === "allowlist" ? ".trust-group-proposal" : ".machine-group";
}

/** The heading of machine `machine` (its ID, "" for none reported) in the list `place`, null once
 * the list doesn't show it. */
function capacityHeading(machine, place) {
  const box = [...document.querySelectorAll(`${capacityBox(place)}[data-machine]`)]
    .find((group) => group.getAttribute("data-machine") === machine);
  return (place === "allowlist" ? box?.closest(".trust-group").querySelector("h4") : box?.querySelector(".machine-name")) ?? null;
}

/** The Dismiss button of capacity proposal `id` as the list `place` shows it now, if it does. */
function capacityDismissButton(id, place) {
  return [...document.querySelectorAll("[data-dismiss-proposal]")]
    .find((button) => button.getAttribute("data-dismiss-proposal") === id && button.closest(capacityBox(place))) ?? null;
}

/** Dismisses capacity proposal `id` (#2408) from the list `place`: the boss takes it off each of
 * its agents' cards and keeps the dismissal. Focus goes to the next proposal's Dismiss on the
 * same machine, else the one before, else the machine's heading; a refusal shows in the boss's
 * words under the button, which keeps focus. */
async function dismissCapacityProposal(id, place = "peers") {
  if (capacityDismissing.has(id)) return;
  const card = capacityDismissButton(id, place)?.closest(capacityBox(place)) ?? null;
  const ids = card ? [...card.querySelectorAll("[data-dismiss-proposal]")]
    .map((button) => button.getAttribute("data-dismiss-proposal")) : [];
  const at = ids.indexOf(id);
  const neighbour = at >= 0 ? ids[at + 1] ?? ids[at - 1] ?? null : null;
  const machine = card?.getAttribute("data-machine") ?? null;
  capacityDismissing.add(id);
  capacityDismissErrors.delete(id);
  renderPeers();
  let dismissed = false;
  try {
    await api(`/api/capacity/proposals/${encodeURIComponent(id)}/dismiss`, { method: "POST" });
    dismissed = true;
    for (const p of state.peers) if (p.capacity_proposal?.id === id) p.capacity_proposal = null;
  } catch (err) {
    capacityDismissErrors.set(id, err.message);
  } finally {
    capacityDismissing.delete(id);
    renderPeers();
  }
  if (!dismissed) {
    capacityDismissButton(id, place)?.focus();
    return;
  }
  const next = neighbour ? capacityDismissButton(neighbour, place) : null;
  (next ?? capacityHeading(machine, place))?.focus();
}

/** A machine's last hour before `nowMs` as small charts of processor use, memory in use and
 * the fullest disk's space in use, 30 columns of two minutes each holding the most of that in
 * percent (null where no sample fell), each with its range in words. None without samples. */
function machineCharts(samples, nowMs) {
  const HOUR = 3_600_000;
  const COLUMNS = 30;
  const since = nowMs - HOUR;
  const n = (value) => typeof value === "number";
  const recent = (samples ?? []).filter((s) => n(s.at_ms) && s.at_ms >= since);
  if (!recent.length) return [];
  const percent = (used, total) => (total > 0 ? Math.floor((used * 100) / total) : null);
  const uses = (s) => [
    n(s.cpu_percent) ? Math.min(s.cpu_percent, 100) : null,
    n(s.memory_total) && n(s.memory_available)
      ? percent(Math.max(s.memory_total - s.memory_available, 0), s.memory_total) : null,
    (s.disks ?? []).reduce((most, d) => {
      const used = percent(Math.max(d.total - d.free, 0), d.total);
      return used === null || (most !== null && most >= used) ? most : used;
    }, null),
  ];
  const columns = [0, 1, 2].map(() => new Array(COLUMNS).fill(null));
  for (const s of recent) {
    const column = Math.min(Math.floor(((s.at_ms - since) * COLUMNS) / HOUR), COLUMNS - 1);
    uses(s).forEach((value, i) => {
      if (value !== null) columns[i][column] = Math.max(columns[i][column] ?? 0, value);
    });
  }
  const range = (values, unit) => {
    if (!values.length) return null;
    const [least, most, last] = [Math.min(...values), Math.max(...values), values[values.length - 1]];
    return least === most ? unit(last) : `${unit(least)}–${unit(most)}, now ${unit(last)}`;
  };
  const cpu = range(recent.map((s) => s.cpu_percent).filter(n), (v) => `${v}%`);
  const memory = range(recent.map((s) => s.memory_available).filter(n), machineSize);
  const free = recent.map((s) => (s.disks ?? []).map((d) => d.free))
    .filter((frees) => frees.length).map((frees) => Math.min(...frees));
  const disk = range(free, machineSize);
  return [
    cpu && { label: "CPU", columns: columns[0], said: cpu },
    memory && { label: "Memory", columns: columns[1], said: `${memory} available` },
    disk && { label: "Disk", columns: columns[2], said: `${disk} free` },
  ].filter(Boolean);
}

/** A size in bytes in words: GiB to a tenth from 1 GiB up, else whole MiB. */
function machineSize(bytes) {
  return bytes >= 2 ** 30 ? machineGib(bytes) : `${Math.floor(bytes / 2 ** 20)} MiB`;
}

/** What each check typically costs each of `peers`, by folder, as the boss learned it from
 * its runs (the median of the last 5 passing): "w1 in app: claims 14 min, 12 GiB peak
 * memory, 40 min of processor time". */
function machineCosts(peers) {
  const lines = [];
  for (const p of peers) {
    const folders = new Map();
    for (const cost of p.check_costs ?? []) {
      const parts = [`${cost.check} ${spanText(cost.millis)}`];
      if (typeof cost.peak_memory === "number") parts.push(`${machineSize(cost.peak_memory)} peak memory`);
      if (typeof cost.cpu_millis === "number") parts.push(`${spanText(cost.cpu_millis)} of processor time`);
      if (!folders.has(cost.folder)) folders.set(cost.folder, []);
      folders.get(cost.folder).push(parts.join(", "));
    }
    for (const [folder, said] of folders) lines.push(`${peerShown(p.name)} in ${folder}: ${said.join("; ")}`);
  }
  return lines;
}

/** Each of `peers` on a release that reports less, with the release to upgrade to:
 * "w2 (v0.53.0): history and check costs not reported: v0.54.0; upgrade to report them", and
 * each whose owner withholds its machine's readings from this agent (#1214). */
function machineNotes(peers) {
  return peers.filter((p) => p.telemetry_note)
    .map((p) => p.load?.machine_withheld
      ? `${peerShown(p.name)}: ${p.telemetry_note}`
      : `${peerShown(p.name)} (${p.version ? `v${p.version}` : "an older release"}): ${p.telemetry_note}`);
}

/** The floors or ceiling one agent's machine report crosses, by its own limits or the
 * defaults (as the agent holds work back): memory and disk under their floors, CPU over its
 * ceiling. */
function machineWarnings(m) {
  const r = m.resources;
  if (!r) return [];
  const GIB = 2 ** 30;
  const limits = m.limits ?? {};
  const n = (value) => typeof value === "number";
  const floor = (bytes) => {
    const tenths = Math.ceil((bytes * 10) / GIB);
    return `${Math.floor(tenths / 10)}${tenths % 10 ? `.${tenths % 10}` : ""} GiB`;
  };
  const warnings = [];
  if (n(r.memory_total) && n(r.memory_available) && r.memory_total > 0) {
    const min = limits.memory_floor ?? Math.max(Math.floor(r.memory_total / 10), 2 * GIB);
    if (r.memory_available < min) {
      warnings.push(`Memory under its floor: ${machineGib(r.memory_available)} available, the floor is ${floor(min)}`);
    }
  }
  for (const disk of [r.home_disk, ...(r.worktree_disks || [])].filter(Boolean)) {
    const min = limits.disk_floor ?? Math.max(Math.floor(disk.total / 10), 10 * GIB);
    if (disk.total > 0 && disk.free < min) {
      warnings.push(`Disk under its floor: ${machineGib(disk.free)} free, the floor is ${floor(min)}`);
    }
  }
  const ceiling = limits.cpu_ceiling ?? 90;
  if (n(r.cpu_percent) && r.cpu_percent > ceiling) {
    warnings.push(`CPU over its ceiling: ${r.cpu_percent}% busy, the ceiling is ${ceiling}%`);
  }
  return warnings;
}

/** A machine's row in the connected peers list: its heading with its mark (#1816), that this
 * agent is on it too (`same`), its numbers, which agents enforce its task budget (#2408),
 * warnings, charts, check costs, notes and proposals. Its heading takes focus once its last
 * proposal is dismissed. */
function machineGroupRow(group, same) {
  const costs = group.costs ?? [];
  const notes = group.notes ?? [];
  return el("li", { class: "machine-group", "data-machine": group.id ?? "" },
    el("h3", {
      class: "machine-name", text: group.title, title: group.id ? `Machine ${group.id}` : null, tabindex: "-1",
    }, machineMark(group.id)),
    same ? el("span", { class: "machine-same" }, ...wholeWords(same)) : null,
    group.stats.length ? el("span", { class: "machine-stats", text: group.stats.join(" · ") }) : null,
    group.budget ? el("span", { class: "machine-stats machine-budget", text: group.budget }) : null,
    group.warnings.length ? el("span", { class: "machine-warnings" },
      group.warnings.map((text) => el("span", { class: "badge warn", text }))) : null,
    group.charts?.length ? el("div", { class: "machine-charts" }, group.charts.map(machineChart)) : null,
    costs.length ? el("div", { class: "machine-costs" },
      el("span", { class: "muted small", text: "Typical check costs (median of the last 5 passing runs):" }),
      el("ul", { class: "machine-cost-list" }, costs.map((text) => el("li", { text })))) : null,
    notes.length ? el("div", { class: "machine-notes" },
      notes.map((text) => el("span", { class: "muted small", text }))) : null,
    (group.proposals ?? []).map((proposal) => machineProposal(proposal)));
}

/** One of a machine's charts: its name, a bar for each two minutes of the last hour (a gap
 * where no sample fell) and its range in words, which screen readers read instead. */
function machineChart(chart) {
  const said = `${chart.label} over the last hour: ${chart.said}`;
  return el("span", { class: "machine-chart", role: "img", "aria-label": said, title: said },
    el("span", { class: "chart-label", text: chart.label }),
    el("span", { class: "chart-bars" }, chart.columns.map((value) => el("span", {
      class: value === null ? "chart-bar empty" : `chart-bar h${Math.round((value * 8) / 100)}`,
    }))),
    el("span", { class: "chart-said", text: chart.said }));
}

/** Whether `tool` is a peer's line of a work drive it can't use now (#5056), by the name
 * src/agent/work_drive.rs gives it. The peer leaves out of its report what went with the drive, so
 * everything else it says stands. */
function isDriveLine(tool) {
  return tool.name === "Work drive" && !tool.ok;
}

/** Why a peer takes no work without its work drive, in its words, as a warning chip. Null when it
 * has no such line, as an older one never does. */
function peerDriveWarning(p) {
  const why = p.tools?.find(isDriveLine)?.why;
  return why ? el("span", { class: "machine-warnings" }, el("span", { class: "badge warn", text: why })) : null;
}

/** A warning chip for each of a peer's folders whose Rust toolchain will fail its Cargo
 * checks, as its agent measured it ("app: Rust 1.93.1, needs 1.94: its clippy and test checks
 * will fail"), and for each tool those checks need that is missing or too old there, with its
 * fix ("web: pnpm isn't installed: its test check will fail; fix: ..."), and where its owner
 * finds the fix. Null when there is none. */
function peerToolchainWarnings(p) {
  const warnings = p.toolchain_warnings ?? [];
  if (!warnings.length) return null;
  return el("span", { class: "peer-toolchain" },
    el("span", { class: "machine-warnings" },
      warnings.map((w) => el("span", { class: "badge warn", text: `${w.share}: ${w.text}` }))),
    el("span", { class: "muted small",
      text: "Steps that check work there go to another member when one can pass. On its machine, proofkin doctor --profile <its profile> names the fix." }));
}

/** The tools a model's shell needs, as the peer reports them (#4895), a line each: OK with its
 * version, its size when Proofkin brought it, and, while that is an older copy, that a newer one
 * is on its way or why it couldn't be brought; one that Proofkin is bringing there; or MISS
 * with why, with why Proofkin couldn't bring it, and what helps on its machine. Its work drive's
 * line is on its row (peerDriveWarning). Null for a peer that sends no report, as older ones don't:
 * that says nothing of them. */
function peerTools(p) {
  const tools = (p.tools ?? []).filter((tool) => !isDriveLine(tool));
  if (!tools.length) return null;
  return el("ul", { class: "peer-tools", "aria-label": "Tools for its models' shell" }, tools.map((tool) => {
    const name = [tool.name, tool.version].filter(Boolean).join(" ");
    const size = typeof tool.size === "number" ? diskSize(tool.size) : null;
    const line = (kind, badge, ...notes) => el("li", {},
      el("span", { class: `badge ${kind}`, text: badge }), [` ${name}`, ...notes.filter(Boolean)].join(" · "));
    if (tool.ok) return line("ok", "OK", tool.brought ? `brought by Proofkin${size ? `, ${size}` : ""}` : null,
      tool.bringing ? "a newer version is being brought" : null,
      tool.failed ? `Proofkin couldn't bring a newer version: ${tool.failed}` : null);
    if (tool.bringing) return line("neutral", "Being brought", size);
    return line("warn", "MISS", tool.why, peerToolFailed(tool), tool.help ? `On its machine: ${tool.help}` : null);
  }));
}

/** Why Proofkin couldn't bring `tool` to its peer, in the peer's words. Null when it didn't try. */
function peerToolFailed(tool) {
  return tool.failed ? `Proofkin couldn't bring it: ${tool.failed}` : null;
}

/** That a peer takes no Copilot steps with a shell, and why (#4895): it reports no PowerShell 7
 * that starts in its sandbox. Null when it takes them, or doesn't say, or when its machine has
 * one that the check in the sandbox couldn't ask (`unchecked`): it still takes them then. */
function peerNoShell(p) {
  const shell = p.tools?.find((tool) => tool.name === "PowerShell 7" && !tool.ok && !tool.unchecked);
  if (!shell) return null;
  const why = peerToolFailed(shell) ?? shell.why;
  return el("span", { class: "machine-warnings" }, el("span", { class: "badge warn", text: shell.bringing
    ? "Takes no Copilot steps with a shell until Proofkin has brought PowerShell 7 there"
    : `Takes no Copilot steps with a shell: PowerShell 7 is missing there${why ? ` (${why})` : ""}` }));
}

/** Different folders on the same worker can have different Rust overrides. */
function peerRustWarnings(p) {
  const warnings = [];
  for (const folder of p.rust_toolchains ?? []) {
    const targets = [];
    if (folder.behind_ci) targets.push(`CI's last rustc ${folder.ci_rustc}`);
    if (folder.behind_pin) targets.push(`rust-toolchain.toml's pin ${folder.pinned}`);
    if (targets.length) warnings.push(`${folder.share}: rustc ${folder.rustc} is behind ${targets.join(" and ")}`);
  }
  if (!warnings.length && p.rustc_behind) warnings.push(`rustc${p.rustc ? ` ${p.rustc}` : ""} is behind CI or a repository pin`);
  return warnings.length ? el("span", { class: "machine-warnings" },
    warnings.map((text) => el("span", { class: "badge warn", text }))) : null;
}

/** A warning chip for each of a peer's folders whose GitHub repository refuses its account,
 * as its agent last asked GitHub: SAML single sign-on, an IP allow list or conditional access,
 * the enterprise boundary or no write access, each saying what to do. A check that failed for a
 * moment (GitHub, or the network to it) says when its agent checks again by itself instead of
 * asking for proofkin doctor (#1600). Null when there is none. */
function peerGithubWarnings(p) {
  const warnings = p.github_warnings ?? [];
  if (!warnings.length) return null;
  const refused = warnings.filter((w) => w.again_at_ms == null);
  const where = refused.length === warnings.length ? "there" : `in ${refused.map((w) => w.share).join(", ")}`;
  return el("span", { class: "peer-github" },
    el("span", { class: "machine-warnings" },
      warnings.map((w) => el("span", { class: "badge warn", text: githubWarningText(w) }))),
    el("span", { class: "muted small", text: refused.length
      ? `Its pushes and pull requests ${where} fail until this is fixed. On its machine, proofkin doctor --profile <its profile> checks again.`
      : "GitHub, or the network to it, failed for a moment: its agent checks again by itself. If it keeps failing, check that machine's network and GitHub's status." }));
}

/** A peer's GitHub warning `w` in words: its folder and what GitHub said, and, after a failure
 * that passes in a moment, when its agent checks again (`again_at_ms`, by its clock), #1600. */
function githubWarningText(w) {
  const text = `${w.share}: ${w.text}`;
  if (w.again_at_ms == null) return text;
  return w.again_at_ms > Date.now() ? `${text}; checking again at ${stamp(w.again_at_ms)}` : `${text}; checking again now`;
}

/** A warning chip for each model a peer's provider refused when this agent's tasks started
 * there (#1963), as the boss keeps it until the peer runs that model again: since when, then
 * the boss's words (the model, the provider's own words and to check its sign-in and plan), and
 * under them until when steps that need it skip the peer. Null when there is none. */
function peerModelWarnings(p, nowMs = Date.now()) {
  const warnings = p.model_warnings ?? [];
  if (!warnings.length) return null;
  const until = Math.max(...warnings.map((w) => w.skipped_until_ms ?? 0));
  const skips = until > nowMs
    ? `Squad and #any steps that need ${warnings.length === 1 ? "it" : "them"} skip ${p.name} until ${stamp(until)}.`
    : `Steps that need ${warnings.length === 1 ? "it" : "them"} go to ${p.name} again.`;
  return el("span", { class: "peer-models" },
    el("span", { class: "machine-warnings" },
      warnings.map((w) => el("span", { class: "badge warn", text: `Since ${stamp(w.since_ms)}: ${w.text}` }))),
    el("span", { class: "muted small",
      text: `${skips} On its machine, proofkin auth status --profile <its profile> checks its sign-in. This warning goes once it runs the model again.` }));
}

/** What a peer's provider refused, short, for its card's compact line (#1963): "Copilot
 * refused claude-opus-5.5". Null when it refused none. */
function peerModelRefused(p) {
  const warnings = p.model_warnings ?? [];
  if (!warnings.length) return null;
  const providers = [...new Set(warnings.map((w) => providerLabel(w.provider)))].join(" and ");
  return `${providers} refused ${warnings.map((w) => w.model).join(", ")}`;
}

/** A warning chip for each provider whose sign-in failed on peer `p` when a task of this agent's
 * ran there (#4476), as the boss keeps it until a task of that provider succeeds there: which,
 * where and since when, then under it the command that signs in again, whether steps skip the
 * peer (not while its deployment falls back to another model) and what ends the warning. Null
 * when there is none. */
function peerSignInWarnings(p) {
  const warnings = p.sign_in_warnings ?? [];
  if (!warnings.length) return null;
  return el("span", { class: "peer-sign-ins" }, warnings.flatMap((w) => {
    const provider = providerLabel(w.provider);
    const then = w.falls_back
      ? `Squad and #any steps on ${provider} still go to ${p.name}, where another model does their work. This warning stays until ${provider} does a task there: send it one by name.`
      : `Then send ${p.name} a ${provider} task by name: squad and #any steps on ${provider} skip it, and this warning stays, until one succeeds there.`;
    return [
      el("span", { class: "machine-warnings" }, el("span", {
        class: "badge warn",
        text: `${provider} sign-in failed on ${p.name} at ${stamp(w.since_ms)}: sign in again there`,
      })),
      el("span", { class: "muted small" }, "On its machine, run ", el("code", { text: w.command }), `. ${then}`),
    ];
  }));
}

/** Which providers' sign-ins failed on a peer and when, short, for its card's compact line
 * (#4476): "Copilot sign-in failed at 22:02". Null when none did. */
function peerSignInFailed(p) {
  return (p.sign_in_warnings ?? [])
    .map((w) => `${providerLabel(w.provider)} sign-in failed at ${stamp(w.since_ms)}`).join(", ") || null;
}

/** What a peer's work keeps on disk and its last cleanup, as its agent last reported them
 * (#1614): its footprint on one line, with when it was measured in its tooltip; on the next,
 * when it last cleaned up and what that removed, then in amber how many it couldn't remove and
 * where its owner reads why. Null for an older peer, or one that withholds its machine's
 * readings from this agent. */
function peerHousekeeping(p) {
  const report = p.housekeeping;
  if (!report?.footprint) return null;
  const cleanup = report.last_cleanup;
  const failed = cleanup?.failed ?? 0;
  const measured = report.at ? ` Measured ${stamp(report.at * 1000)}.` : "";
  return el("span", { class: "peer-housekeeping" },
    el("span", {
      class: "peer-footprint",
      title: `What its work keeps on disk: its worktrees, their build caches, its folders' task branches and the model's session logs.${measured}`,
      text: footprintText(report.footprint),
    }),
    el("span", { class: "peer-cleanup" },
      cleanup ? `Last cleanup ${stamp(cleanup.at * 1000)}: ${cleanupText(cleanup)}`
        : "No cleanup yet: it cleans up hourly and when a task ends",
      failed ? el("span", {
        class: "warn-text",
        text: `; ${failed} couldn't be removed or looked at. On its machine, proofkin worktrees --profile <its profile> says why.`,
      }) : null));
}

/** A footprint in words, its total first: "Footprint: 35 GiB · 3 worktrees (2 GiB) · build
 * caches (30 GiB) · 14 task branches · 40 model session logs (3 GiB)". */
function footprintText(f) {
  const n = (value) => (typeof value === "number" ? value : 0);
  const count = (number, one, many) => `${number} ${number === 1 ? one : many}`;
  const total = n(f.worktree_bytes) + n(f.build_cache_bytes) + n(f.session_log_bytes);
  return [
    `Footprint: ${diskSize(total)}`,
    `${count(n(f.worktrees), "worktree", "worktrees")} (${diskSize(n(f.worktree_bytes))})`,
    `build caches (${diskSize(n(f.build_cache_bytes))})`,
    count(n(f.task_branches), "task branch", "task branches"),
    `${count(n(f.session_logs), "model session log", "model session logs")} (${diskSize(n(f.session_log_bytes))})`,
  ].join(" · ");
}

/** What a cleanup removed, as its agent says it: "removed 2 model session logs and 1 task
 * branch (1 GiB freed)", or "removed nothing", then the build trees past their cap it left to
 * clear before their worktrees' next task. */
function cleanupText(c) {
  const kinds = [
    [c.session_logs, "model session log", "model session logs"],
    [c.task_branches, "task branch", "task branches"],
    [c.idle_caches, "idle worktree's build caches", "idle worktrees' build caches"],
    [c.build_trees, "build tree past its cap", "build trees past their cap"],
  ];
  const freed = kinds.reduce((sum, [removed]) => sum + (removed?.bytes ?? 0), 0);
  const parts = kinds.filter(([removed]) => removed?.count > 0)
    .map(([removed, one, many]) => `${removed.count} ${removed.count === 1 ? one : many}`);
  const listed = parts.length > 1 ? `${parts.slice(0, -1).join(", ")} and ${parts.at(-1)}` : parts[0];
  let text = parts.length ? `removed ${listed} (${diskSize(freed)} freed)` : "removed nothing";
  const deferred = c.deferred ?? 0;
  if (deferred === 1) text += "; 1 build tree past its cap is cleared before its worktree's next task";
  else if (deferred > 1) text += `; ${deferred} build trees past their cap are cleared before their worktrees' next task`;
  return text;
}

/** `bytes` as `proofkin worktrees` says a size: in the largest unit it is at least one of, to
 * a tenth, rounded down ("512 B", "1.5 KiB", "40 GiB"). */
function diskSize(bytes) {
  const units = ["KiB", "MiB", "GiB", "TiB"];
  if (bytes < 1024) return `${bytes} B`;
  let unit = 0;
  while (unit + 1 < units.length && bytes >= 1024 ** (unit + 2)) unit += 1;
  const tenths = Math.floor((bytes * 10) / 1024 ** (unit + 1));
  return `${Math.floor(tenths / 10)}${tenths % 10 ? `.${tenths % 10}` : ""} ${units[unit]}`;
}

/** The peer whose machine limits the dialog edits, and the button that opened it. */
let peerLimitsPeer = null;

function peerLimitsInputs() {
  return {
    slots: "#peer-limits-slots", queue: "#peer-limits-queue", memory: "#peer-limits-memory", disk: "#peer-limits-disk",
    cpu: "#peer-limits-cpu", tasks: "#peer-limits-tasks",
  };
}

/** A size in bytes as the limits form shows it, exactly: "4 GiB", "512 MiB" or bytes. */
function limitSize(bytes) {
  if (typeof bytes !== "number") return "";
  for (const [unit, size] of [["GiB", 2 ** 30], ["MiB", 2 ** 20]]) {
    if (bytes % size === 0) return `${bytes / size} ${unit}`;
  }
  return String(bytes);
}

/** A typed size in bytes, read as `proofkin agent limits` reads it ("4GiB", "500 MB"); null
 * when it isn't one (the server then says why). */
function limitBytes(text) {
  const found = /^(\d+(?:\.\d+)?)\s*([a-z]*)$/i.exec(String(text ?? "").trim());
  if (!found) return null;
  const scale = {
    "": 1, b: 1, k: 2 ** 10, kib: 2 ** 10, m: 2 ** 20, mib: 2 ** 20, g: 2 ** 30, gib: 2 ** 30, t: 2 ** 40, tib: 2 ** 40,
    kb: 1e3, mb: 1e6, gb: 1e9, tb: 1e12,
  }[found[2].toLowerCase()];
  return scale === undefined ? null : Math.round(Number(found[1]) * scale);
}

/** A size in words, as the peer says it: "2 GiB", "1.5 GiB". */
function limitGib(bytes) {
  return `${Number((bytes / 2 ** 30).toFixed(1))} GiB`;
}

/** The limits form's fields for the limits a peer reports; empty ones keep its defaults. */
function peerLimitsFields(limits) {
  const whole = (value) => (typeof value === "number" ? String(value) : "");
  return {
    slots: whole(limits?.tasks),
    queue: whole(limits?.queue),
    memory: limitSize(limits?.memory_floor),
    disk: limitSize(limits?.disk_floor),
    cpu: whole(limits?.cpu_ceiling),
    tasks: whole(limits?.machine_tasks),
  };
}

/** Each field's owner's value and the range a boss may set it within, in words, from what
 * a peer reports (#1107); none for a peer that doesn't report them. */
function peerLimitsRanges(owner) {
  const b = owner?.bounds;
  if (!b) return {};
  const own = owner.limits ?? {};
  const value = (set, fallback) => `Its owner's value: ${set ?? fallback}.`;
  return {
    slots: `${value(own.tasks, 2)} You may set 1 to ${b.tasks_max}.`,
    queue: `${value(own.queue, 10)} You may set 0 to ${b.queue_max}.`,
    memory: `${value(own.memory_floor == null ? null : limitGib(own.memory_floor), "the default")} You may set ${limitGib(b.memory_floor_min)} or more.`,
    disk: `${value(own.disk_floor == null ? null : limitGib(own.disk_floor), "the default")} You may set ${limitGib(b.disk_floor_min)} or more.`,
    cpu: `${value(own.cpu_ceiling == null ? null : `${own.cpu_ceiling}%`, "90%")} You may set 1% to ${b.cpu_ceiling_max}%.`,
    tasks: `${value(own.machine_tasks, "the agents' own slots")} You may set ${b.machine_tasks_max == null ? "1 or more" : `1 to ${b.machine_tasks_max}`}.`,
  };
}

/** The request for the limits as typed, each empty field back to its default (sizes are
 * read by the server, as `proofkin agent limits` reads them); or the field that is wrong
 * and why. With the `owner`'s limits and bounds a peer reports (#1107), a field left at the
 * owner's value isn't sent, and each one must be within the range the owner allows. */
function peerLimitsBody(fields, owner) {
  const body = { reset: true };
  const text = Object.fromEntries(Object.entries(fields).map(([key, value]) => [key, String(value ?? "").trim()]));
  const b = owner?.bounds;
  if (b) {
    const own = peerLimitsFields(owner.limits);
    for (const key of Object.keys(text)) if (text[key] === own[key]) text[key] = "";
  }
  const whole = (value, min, max) => /^\d+$/.test(value) && Number(value) >= min && Number(value) <= max;
  const size = (key, name, min, field) => {
    if (!text[key]) return null;
    const bytes = limitBytes(text[key]);
    if (b && bytes != null && bytes < min) {
      return { field: key, problem: `${name}: enter at least ${limitGib(min)}, the least its owner allows.` };
    }
    body[field] = text[key];
    return null;
  };
  if (text.slots) {
    const max = b?.tasks_max ?? 4294967295;
    if (!whole(text.slots, 1, max)) {
      return { field: "slots", problem: b ? `Tasks at once: enter a whole number from 1 to ${max}.` : "Tasks at once: enter a whole number, at least 1." };
    }
    body.tasks = Number(text.slots);
  }
  if (text.queue) {
    const max = b?.queue_max ?? 4294967295;
    if (!whole(text.queue, 0, max)) {
      return { field: "queue", problem: b ? `Queue: enter a whole number from 0 to ${max}.` : "Queue: enter a whole number." };
    }
    body.queue = Number(text.queue);
  }
  const wrong = size("memory", "Memory floor", b?.memory_floor_min, "memory_floor")
    ?? size("disk", "Disk floor", b?.disk_floor_min, "disk_floor");
  if (wrong) return wrong;
  if (text.cpu) {
    const max = b?.cpu_ceiling_max ?? 100;
    if (!whole(text.cpu, 1, max)) {
      return { field: "cpu", problem: `Processor ceiling: enter a whole percentage from 1 to ${max}.` };
    }
    body.cpu_ceiling = Number(text.cpu);
  }
  if (text.tasks) {
    const max = b?.machine_tasks_max;
    if (!whole(text.tasks, 1, max ?? 4294967295)) {
      return { field: "tasks", problem: max == null ? "Tasks on its machine: enter a whole number, at least 1."
        : `Tasks on its machine: enter a whole number from 1 to ${max}.` };
    }
    body.machine_tasks = Number(text.tasks);
  }
  return { body };
}

/** Opens the machine limits of a peer that lets this agent control it, as it reports them. */
function openPeerLimits(peer, opener) {
  prepareDialog("#peer-limits-dialog");
  const owner = peer.machine?.owner ?? null;
  peerLimitsPeer = { id: peer.id, name: peer.name, opener, owner };
  $("#peer-limits-h").textContent = `Machine limits for ${peerShown(peer.name)}`;
  $("#peer-limits-error").textContent = "";
  const fields = peerLimitsFields(peer.machine?.limits);
  const ranges = peerLimitsRanges(owner);
  for (const [key, id] of Object.entries(peerLimitsInputs())) {
    $(id).value = fields[key];
    $(id).removeAttribute("aria-invalid");
    $(`${id}-range`).textContent = ranges[key] ?? "";
  }
  // A peer that doesn't report its owner's limits keeps today's form (#1107).
  for (const key of ["slots", "queue"]) $(`#peer-limits-${key}-field`).hidden = !owner;
  const note = $("#peer-limits-owner");
  note.hidden = !owner;
  note.textContent = !owner ? ""
    : owner.set_by ? `Some of these limits were set by ${owner.set_by}. A field left at its owner's value goes back to it; its owner's change replaces yours.`
      : `${peerOwnerWords(peer)} allows the ranges below. A field left at its owner's value keeps it; its owner's change replaces yours.`;
  $("#peer-limits-dialog").showModal();
  $(owner ? "#peer-limits-slots" : "#peer-limits-memory").focus();
}

/** Asks the peer to keep the limits as typed; it saves them in its own profile or refuses. */
async function submitPeerLimits(e) {
  e.preventDefault();
  const button = $("#peer-limits-submit");
  const peer = peerLimitsPeer;
  if (buttonBusy(button) || !peer) return;
  const dialog = $("#peer-limits-dialog");
  const error = $("#peer-limits-error");
  const inputs = peerLimitsInputs();
  error.textContent = "";
  for (const id of Object.values(inputs)) $(id).removeAttribute("aria-invalid");
  const typed = Object.fromEntries(Object.entries(inputs).map(([key, id]) => [key, $(id).value]));
  const { body, field, problem } = peerLimitsBody(typed, peer.owner);
  if (!body) {
    error.textContent = problem;
    $(inputs[field]).setAttribute("aria-invalid", "true");
    $(inputs[field]).focus();
    return;
  }
  try {
    await busyButton(button, "Saving…", () =>
      api(`/api/peers/${encodeURIComponent(peer.id)}/limits`, { method: "POST", body: JSON.stringify(body) }));
    if (dialog.open) dialog.close();
    toast(`${peerShown(peer.name)} saved its machine limits`);
  } catch (err) {
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    if (dialog.open && focusLost()) button.focus();
  }
}

function peerLimitsButton(peer) {
  const id = `peer-limits-${peer.id}`;
  return el("button", {
    id, type: "button", class: "btn small", "aria-label": `Machine limits for ${peerShown(peer.name)}`,
    title: "The memory and disk floors, processor ceiling and task budget this peer keeps on its machine",
    onclick: () => openPeerLimits(peer, id),
  }, "Machine limits…");
}

/** When peer `id` is usually away, as this agent learned it from when the peer connected and
 * went away (#1943): its allowlist entry's `usual_absences`; none while none is learned. */
function peerUsualAbsences(id) {
  return (state.trusted ?? []).find((t) => t.id === id)?.usual_absences ?? [];
}

/** A peer's usual absences in words: their list ("away 00:20–06:00 daily"), on how many of the
 * days watched, and in a tooltip when the next is; null when none is learned. */
function usualAbsencesWords(absences) {
  if (!absences?.length) return null;
  const each = absences.map((a) => {
    const next = a.next_start_ms != null && a.next_end_ms != null
      ? `; next from ${stamp(a.next_start_ms)} to ${stamp(a.next_end_ms)}` : "";
    return `${a.text}: on ${a.days} of the last ${a.of} days${next}`;
  });
  return {
    list: absences.map((a) => a.text).join(", "),
    title: ["Learned from when it connected and went away. The boss doesn't start a long squad step on it just before.", ...each]
      .join(String.fromCharCode(10)),
    days: absences.map((a) => `${a.days} of the last ${a.of} days`).join(", "),
  };
}

/** On an allowlisted peer's entry, when it is usually away (#1943): "Usually away 00:20–06:00
 * daily (6 of the last 7 days)"; none while none is learned. */
function trustAbsences(t) {
  const away = usualAbsencesWords(t.usual_absences);
  if (!away) return null;
  return el("span", {
    class: "trust-absences", title: away.title,
    text: `Usually ${away.list} (${away.days})`,
  });
}

/** What an allowlisted peer's tasks used of your model accounts today and this month, and
 * the caps you set it (#1212); nothing for a peer that may not delegate and has neither. */
function trustUsage(t) {
  const u = t.usage;
  if (!u || (!t.can_delegate && u.month === "no tasks" && u.caps_text === "none")) return null;
  return el("span", {
    class: "trust-usage",
    title: "What its tasks used of your model accounts, as the providers reported it, and the time they took",
  },
  el("span", { text: `Used of your accounts today: ${u.today}` }),
  el("span", { text: `This month: ${u.month}` }),
  el("span", { text: `Caps: ${u.caps_text}` }));
}

/** An allowlisted peer's grants that have a default for its kind of peer (#2622), each with its
 * name, how its value is said after that name (`say`) or alone (`chip`), and whether a value
 * gives more than another (`more(a, b)`: a raises power over b). */
function trustGrants() {
  const yes = (v) => (v ? "yes" : "no");
  const may = (what) => (v) => `may${v ? "" : " not"} ${what} this agent`;
  const raises = (a, b) => Boolean(a) && !b;
  const access = (v) => ACCESS_SHORT[v] ?? originValueWords(v);
  return [
    {
      key: "tasks_per_hour", label: "Tasks an hour", say: originValueWords, chip: (v) => `${v}/h`,
      more: (a, b) => Number(a) > Number(b),
    },
    {
      key: "access", label: "Access", say: access, chip: access,
      more: (a, b) => trustAccessRank(a) > trustAccessRank(b),
    },
    {
      key: "shares", label: "Folders", say: originValueWords, chip: (v) => `folders ${originValueWords(v)}`,
      more: (a, b) => (a ?? []).some((f) => !(b ?? []).includes(f)),
    },
    { key: "can_upgrade", label: "May upgrade this agent", say: yes, chip: may("upgrade"), more: raises },
    { key: "can_control", label: "May control this agent", say: yes, chip: may("control"), more: raises },
  ];
}

/** How much an access lets a task do: read only, then edit files, then full. */
function trustAccessRank(access) {
  return ["read-only", "workspace-write", "full"].indexOf(access);
}

/** Where each of an allowlisted peer's grants comes from (#2622): its default for this kind of
 * peer, or set for this peer, then marked Modified with its own Reset. Nothing from an agent
 * that serves no origins. */
function trustOrigins(t) {
  if (!t.origins) return null;
  const items = trustGrants().filter((g) => t.origins[g.key]).map((g) => {
    const origin = t.origins[g.key];
    const name = `${g.label.toLowerCase()} for ${peerShown(t.name)}`;
    return el("li", { id: `trust-origin-${t.id}-${g.key}`, "data-grant": g.key, tabindex: "-1" },
      el("span", { class: "trust-origin-name", text: `${g.label}: ${g.say(origin.value)}` }),
      originLine(origin, { name, say: g.say, reset: (button) => resetTrustGrant(t, g, button) }));
  });
  if (!items.length) return null;
  return el("ul", { class: "trust-origins", "aria-label": `Where ${peerShown(t.name)}'s grants come from` }, ...items);
}

/** Reset (#2622): gives allowlisted peer `t` grant `g`'s default for its kind of peer. One that
 * lowers what it may do applies at once; one that raises it (its default gives more than you
 * set) asks first, naming what it may then do. Focus stays on the grant's line in Details,
 * else on the peer's row, or where trustRowGone says once the filters hide it. */
async function resetTrustGrant(t, g, button) {
  const origin = t.origins?.[g.key];
  if (!origin || buttonBusy(button)) return;
  const who = peerShown(t.name);
  if (g.more(origin.fallback, origin.value)) {
    const ok = await confirmDialog({
      title: `Reset ${g.label.toLowerCase()} for ${who}?`,
      body: `${who} then gets its default: ${g.label.toLowerCase()} ${g.say(origin.fallback)}, more than the ${g.say(origin.value)} you set.`,
      confirm: `Reset to ${g.say(origin.fallback)}`,
      irreversible: true,
      // A live update may draw the list again while it asks.
      focusFallback: trustFocus(button),
    });
    if (!ok) return;
  }
  const line = `trust-origin-${t.id}-${g.key}`;
  try {
    const answer = await busyButton(button, "Resetting…", () =>
      api(`/api/trust/${encodeURIComponent(t.id)}/reset`, { method: "POST", body: JSON.stringify({ setting: g.key }) }));
    const entry = state.trusted.find((p) => p.id === t.id);
    if (entry && answer?.origins) {
      entry.origins = answer.origins;
      for (const grant of trustGrants()) {
        if (answer.origins[grant.key]) entry[grant.key] = answer.origins[grant.key].value;
      }
    }
    toast(`Reset ${g.label.toLowerCase()} for ${who} to its default: ${g.say(origin.fallback)}`);
    drawTrustList();
  } catch (err) {
    toast(err.message, "error");
  } finally {
    if (focusLost()) {
      (document.getElementById(line) ?? document.getElementById(`trust-peer-${t.id}`) ?? trustRowGone(t.id))?.focus();
    }
  }
}

/** The caps dialog's fields: the cap each sets, its input and its label. */
const PEER_CAPS = [
  ["tasks_per_day", "#peer-caps-tasks-day", "Tasks a day"],
  ["tasks_per_month", "#peer-caps-tasks-month", "Tasks a month"],
  ["tokens_per_day", "#peer-caps-tokens-day", "Tokens a day"],
  ["tokens_per_month", "#peer-caps-tokens-month", "Tokens a month"],
  ["requests_per_day", "#peer-caps-requests-day", "Premium requests a day"],
  ["requests_per_month", "#peer-caps-requests-month", "Premium requests a month"],
];

/** The peer whose caps the dialog edits, and the id of the button that opened it. */
let peerCapsPeer = null;

/** Opens the caps on what an allowlisted peer's tasks may use of your accounts, as set. */
function openPeerCaps(t, opener) {
  prepareDialog("#peer-caps-dialog");
  peerCapsPeer = { id: t.id, name: t.name, opener };
  $("#peer-caps-h").textContent = `Usage caps for ${peerShown(t.name)}`;
  $("#peer-caps-used").textContent = t.usage
    ? `Its tasks used of your accounts today: ${t.usage.today}. This month: ${t.usage.month}.`
    : "";
  $("#peer-caps-error").textContent = "";
  const caps = t.usage?.caps ?? {};
  for (const [key, id] of PEER_CAPS) {
    $(id).value = typeof caps[key] === "number" ? String(caps[key]) : "";
    $(id).removeAttribute("aria-invalid");
  }
  $("#peer-caps-dialog").showModal();
  $(PEER_CAPS[0][1]).focus();
}

/** Saves the caps as typed, each empty field no cap: they replace the peer's caps and apply
 * to its next task. */
async function submitPeerCaps(e) {
  e.preventDefault();
  const button = $("#peer-caps-submit");
  const peer = peerCapsPeer;
  if (buttonBusy(button) || !peer) return;
  const dialog = $("#peer-caps-dialog");
  const error = $("#peer-caps-error");
  error.textContent = "";
  for (const [, id] of PEER_CAPS) $(id).removeAttribute("aria-invalid");
  const body = {};
  for (const [key, id, label] of PEER_CAPS) {
    const input = $(id);
    const text = input.value.trim();
    if (input.validity?.badInput || (text && !(/^\d+$/.test(text) && Number.isSafeInteger(Number(text))))) {
      error.textContent = `${label}: enter a whole number, 0 or more, or leave it empty for no cap.`;
      input.setAttribute("aria-invalid", "true");
      input.focus();
      return;
    }
    if (text) body[key] = Number(text);
  }
  try {
    await busyButton(button, "Saving…", () =>
      api(`/api/trust/${encodeURIComponent(peer.id)}/caps`, { method: "PUT", body: JSON.stringify(body) }));
    if (dialog.open) dialog.close();
    toast(`Saved ${peerShown(peer.name)}'s usage caps`);
  } catch (err) {
    if (dialog.open) error.textContent = err.message;
    else toast(err.message, "error");
  } finally {
    if (dialog.open && focusLost()) button.focus();
  }
}

/** A peer's folders whose checks can run on demand: those with checks of their own. */
function checkRunShares(peer) {
  return (peer.shares ?? []).filter((s) => s.checks?.length);
}

/** The peer the Run checks dialog runs them on: { id, name, opener }. */
let checksRunPeer = null;

function checksRunButton(peer) {
  const id = `checks-run-${peer.id}`;
  return el("button", {
    id, type: "button", class: "btn small", "aria-label": `Run checks on ${peerShown(peer.name)}`,
    title: "Run its folders' checks now, with no model, on the default branch or a pull request's branch",
    onclick: () => openChecksRun(peer, id),
  }, "Run checks…");
}

/** Opens Run checks for a peer: its folders with checks, the first one's checks to pick. */
function openChecksRun(peer, opener) {
  prepareDialog("#checks-run-dialog");
  checksRunPeer = { id: peer.id, name: peer.name, opener };
  $("#checks-run-h").textContent = `Run checks on ${peerShown(peer.name)}`;
  $("#checks-run-error").textContent = "";
  $("#checks-run-branch").value = "";
  const select = $("#checks-run-share");
  select.replaceChildren(...checkRunShares(peer).map((s) => el("option", { value: s.name, text: s.name })));
  renderChecksRunList();
  $("#checks-run-dialog").showModal();
  select.focus();
}

/** The chosen folder's checks, as boxes to tick. */
function renderChecksRunList() {
  const peer = state.peers.find((p) => p.id === checksRunPeer?.id);
  const share = (peer?.shares ?? []).find((s) => s.name === $("#checks-run-share").value);
  $("#checks-run-list").replaceChildren(...(share?.checks ?? []).map((name) =>
    el("label", { class: "mcp-chip" },
      el("input", { type: "checkbox", value: name }),
      el("span", { class: "mono", text: name }))));
}

/** Asks the peer to run the ticked checks now; its task card shows their output as it comes. */
async function submitChecksRun(e) {
  e.preventDefault();
  const button = $("#checks-run-submit");
  const peer = checksRunPeer;
  if (buttonBusy(button) || !peer) return;
  const dialog = $("#checks-run-dialog");
  const error = $("#checks-run-error");
  error.textContent = "";
  const checks = [...$("#checks-run-list").querySelectorAll("input:checked")].map((i) => i.value);
  if (!checks.length) {
    error.textContent = "Pick at least one check to run.";
    $("#checks-run-list input")?.focus();
    return;
  }
  const branch = $("#checks-run-branch").value.trim();
  try {
    const task = await busyButton(button, "Starting…", () => api("/api/checks/run", {
      method: "POST",
      body: JSON.stringify({ peer: peer.id, share: $("#checks-run-share").value, checks, branch: branch || null }),
    }));
    if (dialog.open) dialog.close();
    toast(`${peerShown(peer.name)} is running ${checks.join(", ")}: task #${task.id} shows their output`);
  } catch (err) {
    if (dialog.open) showRequestError(error, err);
    else toast(err.message, isRestarting(err) ? "" : "error");
  } finally {
    if (dialog.open && focusLost()) button.focus();
  }
}

/** A peer that reviews pull requests for this agent (#1127): "reviews PRs", with what it
 * reviews, how and as whom in its title. */
function peerReviewsBadge(p) {
  if (!p.reviews?.length) return null;
  const lines = p.reviews.map((r) => {
    const how = [r.model, r.engine].filter(Boolean).join(", ");
    const as = r.login ? ` as @${r.login}` : "";
    return `${r.repo}${how ? ` (${how})` : ""}${as}${r.checks ? ", runs its checks" : ""}`;
  });
  return el("span", {
    class: "badge peer-reviews",
    title: `Reviews pull requests for this agent: ${lines.join("; ")}`,
    text: "reviews PRs",
  });
}

/** Each repository whose pull requests peer `p` offers to review (#4770), one a line: that it
 * reviews them, or that it can't yet and what is missing, in the agent's words. Null when it
 * offers none, or for an older agent, which doesn't say. */
function peerReviewOffers(p) {
  if (!p.review_offers?.length) return null;
  return el("ul", { class: "peer-review-offers small", role: "list", "aria-label": `Pull requests ${p.name} reviews` },
    p.review_offers.map((o) => el("li", {
      class: o.usable ? "muted" : "warn-text",
      text: o.usable ? `Reviews pull requests of ${o.repo}`
        : `Can't review pull requests of ${o.repo} yet${o.missing ? `: ${o.missing}` : ""}`,
    })));
}

/** A peer that approves pull requests for this agent (#1128): "approves PRs" when it
 * approves automatically on its owner's conditions, "approves if asked" when its owner
 * decides each, with the repositories in its title. One that only comments its automatic
 * decisions (comment-only, #1209) approves nothing. */
function peerApprovesBadge(p) {
  const approving = (p.reviews ?? []).filter((r) => (r.approve === "auto" && !r.comment_only) || r.approve === "ask");
  if (!approving.length) return null;
  const auto = approving.some((r) => r.approve === "auto");
  const lines = approving.map((r) => `${r.repo} ${r.approve === "auto" ? "automatically, on its owner's conditions" : "when its owner approves"}`);
  return el("span", {
    class: `badge peer-approves ${auto ? "auto" : "ask"}`,
    title: `Approves pull requests for this agent: ${lines.join("; ")}`,
    text: auto ? "approves PRs" : "approves if asked",
  });
}

function resolvedRefusal(peer) {
  return state.ignored.includes(peer) || state.trusted.some((t) => t.id === peer);
}

function hideResolvedRefusals() {
  if (state.ignored.length) {
    const remaining = state.feed.filter((item) => !state.ignored.includes(item.peer));
    if (remaining.length !== state.feed.length) {
      state.feed = remaining;
      renderFeed();
      return;
    }
  }
  for (const actions of document.querySelectorAll("#feed .feed-peer-actions")) {
    if (resolvedRefusal(actions.dataset.peer)) actions.remove();
  }
}

function refusalActions(peer) {
  const error = el("span", { class: "form-error", role: "alert" });
  const ignore = el("button", {
    type: "button", class: "btn small", title: "Refuse this peer without showing notices",
    onclick: async () => {
      if (buttonBusy(ignore)) return;
      const restore = markBusy(ignore, "Saving…");
      error.textContent = "";
      try {
        await api(`/api/trust/${encodeURIComponent(peer)}/ignore`, { method: "POST" });
        if (!state.ignored.includes(peer)) state.ignored.push(peer);
        hideResolvedRefusals();
      } catch (err) {
        error.textContent = err.message;
      } finally {
        restore();
      }
    },
  }, "Ignore");
  return el("span", { class: "feed-peer-actions", "data-peer": peer },
    el("button", {
      type: "button", class: "btn small",
      title: "Open Add peer with its endpoint id. Only allowlist someone you know: compare it with what they sent you.",
      onclick: () => openAddDialog(peer),
    }, "Allowlist…"), ignore, error);
}

function feedNode(item) {
  if (item.kind === "chat") {
    // Its avatar is the sending peer's, from the key it connected with. A public message's name
    // is the one the sender gives: when it isn't the name you allowlisted that peer as, say so.
    // A peer you renamed shows by the name you gave it, its real name in its tooltip (#1890).
    const id = item.from_id ?? state.trusted?.find((t) => t.name === item.from)?.id;
    const listed = item.private || !item.from_id ? null : state.trusted?.find((t) => t.id === item.from_id)?.name;
    const from = listed && listed !== item.from
      ? [item.from, " (allowlisted as ", peerNameNode(listed), ")"]
      : item.private
        ? [el("span", { ...peerRealName(state.trusted?.find((t) => t.id === item.from_id)?.name), text: item.from })]
        : [peerNameNode(item.from)];
    // Who sent it: the name its owner gave themselves (#1890), yours or the one its peer says.
    const owner = item.self ? null : item.display_name
      ? el("span", { class: "msg-owner", title: "The name its owner gave themselves, as the peer says it", text: ` (${item.display_name})` })
      : null;
    return el("div", { class: `msg${item.self ? " self" : ""}` },
      item.self ? null : avatar({ id, key: id ?? item.from }),
      el("div", { class: "msg-body" },
        el("div", { class: "meta" }, ...(item.self ? [item.display_name ? `${item.display_name} (you)` : "You"] : [...from, owner]),
          " · ", el("time", { text: stamp(item.ts) })),
        // A peer's message is text from outside (#2624): each link shows its host and each hidden
        // character shows, counted. Yours shows as you wrote it.
        markdownShown.chat(item.text ?? "", item.self ? chatRefs() : { ...chatRefs(), untrusted: true })));
  }
  const sleepWarning = item.action === "keep-awake-on-battery";
  return el("div", { class: "sys", "data-level": item.level ?? "info" },
    el("div", { class: "sys-body" },
      ...feedText(item),
      sleepWarning ? keepAwakeAction()
        : item.peer && !resolvedRefusal(item.peer) ? refusalActions(item.peer) : null),
    el("time", { text: stamp(item.ts) }));
}

/** Notices this long show their start, with Show more for the rest. */
const FEED_SHORT = 240;
const feedOpen = new Set();

/** `text` cut at a word at most `max` characters in, with an ellipsis. */
function shortText(text, max) {
  if (text.length <= max) return text;
  const head = text.slice(0, max);
  const space = head.lastIndexOf(" ");
  return `${(space > max / 2 ? head.slice(0, space) : head).replace(/[\s,;:(]+$/, "")}…`;
}

/** A notice's words, and Show more when they're long. */
function feedText(item) {
  const text = item.text ?? "";
  // A few more words aren't worth a click.
  if (text.length <= FEED_SHORT + 40) return [el("p", { class: "sys-text" }, ...feedParts(text))];
  let open = feedOpen.has(item.id);
  const shown = () => feedParts(open ? text : shortText(text, FEED_SHORT));
  const p = el("p", { class: "sys-text" }, ...shown());
  const toggle = el("button", {
    type: "button", class: "btn link small", "aria-expanded": String(open),
    onclick: () => {
      open = !open;
      if (open) feedOpen.add(item.id);
      else feedOpen.delete(item.id);
      p.replaceChildren(...shown());
      toggle.textContent = open ? "Show less" : "Show more";
      toggle.setAttribute("aria-expanded", String(open));
    },
  }, open ? "Show less" : "Show more");
  return [p, toggle];
}

// What a notice names, made short: GitHub issues and pull requests ("#492 (https://…/492)" is
// just #492) and evidence runs as links, commits as their first 10 characters. Only GitHub
// links: model-written text in a notice never links anywhere else.
const FEED_LINKS = new RegExp([
  String.raw`#(?<ref>\d+) \((?<refUrl>https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/(?:pull|issues)\/\k<ref>)\)`,
  String.raw`(?<url>https:\/\/github\.com\/(?<repo>[\w.-]+\/[\w.-]+)\/(?<kind>pull|issues)\/(?<n>\d+))(?![\w/#?])`,
  String.raw`\b(?<run>\d{8}-\d{6}-[0-9a-f]{4,8})\b`,
  String.raw`\b(?<sha>[0-9a-f]{40})\b`,
].join("|"), "g");

function feedParts(text) {
  const parts = [];
  let at = 0;
  for (const m of text.matchAll(FEED_LINKS)) {
    const { ref, refUrl, url, repo, kind, n, run, sha } = m.groups;
    parts.push(...wholeWords(text.slice(at, m.index)));
    if (ref) {
      parts.push(externalLink(refUrl, `#${ref}`, `#${ref} on GitHub`));
    } else if (url) {
      parts.push(externalLink(url, `${repo}#${n}`, `${kind === "pull" ? "Pull request" : "Issue"} ${repo}#${n} on GitHub`));
    } else if (run) {
      parts.push(el("button", {
        type: "button", class: "btn link feed-run", "aria-label": `Open evidence run ${run}`,
        onclick: () => openRun(run),
      }, run));
    } else {
      parts.push(el("span", { class: "mono", title: sha, text: sha.slice(0, 10) }));
    }
    at = m.index + m[0].length;
  }
  parts.push(...wholeWords(text.slice(at)));
  return parts.filter((p) => p !== "");
}

// What the conversation shows: everything, messages only, or activity only.
const FEED_SHOW_KEY = "p2pagents-feed-show";
let feedShow = ["all", "chat", "activity"].includes(localStorage.getItem(FEED_SHOW_KEY))
  ? localStorage.getItem(FEED_SHOW_KEY) : "all";

function feedShows(item) {
  return feedShow === "all" || (feedShow === "chat") === (item.kind === "chat");
}

function setFeedShow(show) {
  feedShow = show;
  localStorage.setItem(FEED_SHOW_KEY, show);
  for (const b of document.querySelectorAll("[data-feed-show]")) {
    b.setAttribute("aria-checked", String(b.dataset.feedShow === show));
    b.tabIndex = b.dataset.feedShow === show ? 0 : -1;
  }
  renderFeed({ bottom: true });
}

/** How many of the feed's items it draws at first, and how many more each Show more draws of
 * those the page holds already (#3184), before it reads earlier ones from the agent. */
const FEED_PAGE = 100;

/** What the feed drew (#3184): how many of its newest items it draws (`shown`), and each item's
 * element by its key, with what it was drawn from (sig, and the names and links of `ctx`), so a
 * redraw keeps the element of an item that didn't change. */
function feedView() {
  feedView.state ??= { shown: FEED_PAGE, rows: new Map() };
  return feedView.state;
}

/** An item's key in the feed: its id. */
function feedKey(item, i) {
  return item.id == null ? `at:${i}` : `id:${item.id}`;
}

/** What every item's element depends on beyond the item itself: the peers it offers to
 * allowlist or ignore, the names it shows, the day (stamp's words change with it), and, with
 * `chats`, the names and links a message's text shows. */
function feedContext(chats) {
  const refs = chats ? chatRefsKey(chatRefs()) : "";
  return JSON.stringify([refs, state.trusted ?? [], state.ignored ?? [], state.peerNames ?? null, new Date().toDateString()]);
}

/** Draws the feed (#3184): its newest `shown` items the filter shows, oldest first, each item's
 * element kept while it is as it was; Show more atop while the page or the agent holds earlier
 * ones; and below them, the first steps or why it is empty. With `bottom`, or when it was at its
 * bottom, it scrolls to its bottom; else the owner's place stays put. `keepStart` keeps the first
 * steps' element as it is. */
function renderFeed({ bottom = false, keepStart = false } = {}) {
  const feed = $("#feed");
  const view = feedView();
  const atBottom = bottom || !(feed.scrollHeight > feed.scrollTop + feed.clientHeight + 80);
  const items = state.feed.filter(feedShows);
  const from = Math.max(0, items.length - view.shown);
  const ctx = feedContext(items.slice(from).some((item) => item.kind === "chat"));
  const kept = new Map();
  const drawn = items.slice(from).map((item, i) => {
    const key = feedKey(item, from + i);
    const sig = JSON.stringify(item);
    const hit = view.rows.get(key);
    const node = hit && hit.sig === sig && hit.ctx === ctx ? hit.node : feedNode(item);
    kept.set(key, { sig, ctx, node });
    return { key, node };
  });
  view.rows = kept;
  const parts = [];
  // The page has the feed's newest page (#3182): the earlier items come on Show more, or as
  // the feed is scrolled to its top.
  if (from > 0 || state.feedNext) parts.push({ key: "more", node: null, make: feedMoreRow });
  parts.push(...drawn);
  // A new agent's first steps (nobody on its allowlist yet, whatever else happened);
  // else, until something happens beyond this agent's own notices, what will show up
  // here. Below those notices, never instead of them.
  const start = getStartedNode();
  if (start) {
    parts.push({ key: "start", node: start, keep: keepStart });
  } else if (feedShow === "chat" && !state.feed.some((i) => i.kind === "chat")) {
    parts.push({ key: "empty", node: el("div", { class: "feed-empty" },
      icon(ICONS.peers),
      el("h2", { text: "No messages yet" }),
      el("p", { text: "Messages from you and your peers show up here. All shows the activity too." })) });
  } else if (feedShow === "activity" && !state.feed.some((i) => i.kind !== "chat")) {
    parts.push({ key: "empty", node: el("div", { class: "feed-empty" },
      icon(ICONS.peers),
      el("h2", { text: "No activity yet" }),
      el("p", { text: "Peers joining and leaving, plans and their results show up here." })) });
  } else if (!state.feed.some((i) => i.kind === "chat" || i.level !== "info")) {
    parts.push({ key: "empty", node: el("div", { class: "feed-empty" },
      icon(ICONS.peers),
      el("h2", { text: "No messages yet" }),
      el("p", { text: "Messages, peers joining and leaving, and tasks from peers show up here." })) });
  }
  reconcileList(feed, parts, {
    key: (p) => p.key,
    create: (p) => p.node ?? p.make(),
    // Show more keeps its row, busy or saying why its read failed.
    update: (old, p) => (p.key === "more" || p.keep ? old : p.node),
  });
  if (atBottom) feed.scrollTop = feed.scrollHeight;
}

/** The row atop the feed that draws its earlier items: its button, and where a failed read
 * says why. */
function feedMoreRow() {
  const button = el("button", { type: "button", class: "btn small feed-more", text: "Show more" });
  button.addEventListener("click", () => loadEarlierFeed());
  return el("div", { class: "feed-more-row" }, button,
    el("p", { class: "form-error feed-more-error", role: "alert" }));
}

/** Show more atop the feed: draws FEED_PAGE more of the earlier items the page holds (#3184),
 * else reads the feed's page before the items it holds (#3182), GET /api/feed with the cursor the
 * last page gave, and puts them above; either way keeping the place the owner was reading. Once
 * at a time: while it reads, the button is busy (#2670) and says so. */
async function loadEarlierFeed() {
  const feed = $("#feed");
  const view = feedView();
  const items = state.feed.filter(feedShows);
  const keepPlace = () => {
    const below = feed.scrollHeight - feed.scrollTop;
    renderFeed();
    feed.scrollTop = feed.scrollHeight - below;
  };
  if (items.length > view.shown) {
    view.shown += FEED_PAGE;
    keepPlace();
    return;
  }
  const cursor = state.feedNext;
  const button = feed.querySelector(".feed-more");
  if (!cursor || !button || buttonBusy(button)) return;
  const error = feed.querySelector(".feed-more-error");
  const restore = markBusy(button, "Loading…");
  error.textContent = "";
  try {
    const page = await api(`/api/feed?limit=30&cursor=${encodeURIComponent(cursor)}`);
    if (state.feedNext !== cursor) return;
    const shown = new Set(state.feed.map((item) => item.id));
    const earlier = (page?.items ?? [])
      .filter((item) => !shown.has(item.id) && !state.ignored.includes(item.peer))
      .reverse();
    state.feed = [...earlier, ...state.feed];
    state.feedNext = page?.next ?? null;
    view.shown = Math.min(view.shown, items.length) + earlier.filter(feedShows).length;
    keepPlace();
  } catch (err) {
    error.textContent = `Couldn't read the earlier activity: ${err.message}`;
  } finally {
    restore();
  }
}

/** New items at the feed's bottom (#3184): each asks for the feed to be drawn at the next frame
 * (requestRedraw), so a burst of them draws it once, the feed following them while it was at
 * its bottom; else the place the owner reads stays put, and the items drawn stay drawn. The
 * owner's own message shows at once, the feed following it. */
function appendFeed(item) {
  if (state.ignored.includes(item.peer)) return;
  state.feed.push(item);
  if (!feedShows(item)) return;
  const feed = $("#feed");
  const view = feedView();
  const nearBottom = view.follow || !(feed.scrollHeight > feed.scrollTop + feed.clientHeight + 80);
  if (!nearBottom && !item.self) view.shown += 1;
  view.follow = nearBottom || Boolean(item.self);
  if (item.self || typeof requestRedraw !== "function") feedRedraw();
  else requestRedraw("feed");
}

/** Draws the feed as appendFeed asked: following its bottom, it draws its newest page again, not
 * the items a reading away from the bottom kept drawn as more came (#3184). */
function feedRedraw() {
  const view = feedView();
  const bottom = Boolean(view.follow);
  view.follow = false;
  if (bottom) view.shown = Math.min(view.shown, FEED_PAGE);
  renderFeed({ bottom, keepStart: true });
}

