// ---------- health and knowledge ----------
const INCIDENT_TEXT = { opened: "Incident opened", tsg: "TSG", assessed: "Debugging agent", learned: "Learned a TSG", escalated: "Needs a person", resolved: "Resolved" };

/** Loads the health dashboard and knowledge. The agent answers from them as it last worked them
 * out (#3180): with none yet, they are asked for again soon, and an `ops` event says when they
 * change. After an action that changed them, `settle` waits for the agent to work them out
 * again; `refresh` asks it to now. */
async function loadOps({ settle = false, refresh = false } = {}) {
  // How often, and how many times, the dashboard is asked for again while the agent works it out.
  const settleMs = 300;
  const settleTries = 50;
  let ops = await api(refresh ? "/api/ops?refresh=1" : "/api/ops");
  for (let tries = 0; (settle || refresh) && ops.state_refreshing && tries < settleTries; tries++) {
    await new Promise((resolve) => setTimeout(resolve, settleMs));
    ops = await api("/api/ops");
  }
  if (ops.state_at_ms === null) {
    setTimeout(() => loadOps().catch(() => {}), settleMs);
    return;
  }
  state.ops = ops;
  $("#incident-count").textContent = ops.open_incidents;
  $("#incident-count").classList.toggle("alert", ops.open_incidents > 0);
  const health = $("#health");
  health.replaceChildren();
  const fixMain = fixMainHealthNode(ops.fix_main);
  if (fixMain) health.append(fixMain);
  if (!ops.monitors.length) {
    health.append(el("p", { class: "muted small" }, "No monitors yet. ", el("strong", { text: "Add monitor" }),
      " runs a check of one of this agent's folders again and again, measures its availability and heals incidents with troubleshooting guides."));
  }
  renderMonitors();
  // What the monitors' list is followed by: the last day's numbers, and what happened.
  const more = $("#health-more");
  more.replaceChildren();
  const t = ops.tasks;
  const r = ops.runs;
  const tasks = t.total
    ? `${t.total} peer task${t.total === 1 ? "" : "s"} (${counts([[t.done, "done"], [t.failed, "failed"], [t.refused, "refused"]]) || "none finished"})${t.avg_secs != null ? `, ${duration(t.avg_secs * 1000)} on average` : ""}`
    : "no peer tasks";
  const runs = r.total
    ? `evidence runs: ${counts([[r.passed, "passed"], [r.failed, "failed"], [r.unclaimed, "without claims"]])}`
    : "no evidence runs";
  more.append(el("p", { class: "task-meta", text: `Last 24 h: ${tasks} · ${runs}` }));
  // Other people whose peers acted with your accounts, by person (#1210).
  if (ops.people?.length) {
    more.append(el("details", {},
      el("summary", { text: `Other people's peers that acted as you (${ops.people.length})` }),
      el("ul", { class: "task-meta" }, ...ops.people.map((p) => el("li", {},
        el("strong", { text: p.account }),
        ` through ${p.peers.join(", ")}: ${counts([[p.mcp_tasks, p.mcp_tasks === 1 ? "task with your MCP servers" : "tasks with your MCP servers"], [p.workiq_calls, p.workiq_calls === 1 ? "Work IQ call" : "Work IQ calls"]])}${p.servers.length ? ` (${p.servers.join(", ")})` : ""}`)))));
  }
  // Peers that delegate well above their usual, before their tasks-per-hour limit stops them (#1211).
  const unusual = ops.unusual_delegation ?? [];
  if (unusual.length) {
    more.append(el("div", { class: "unusual-delegation" },
      el("strong", { text: `Unusual delegation (${unusual.length})` }),
      el("ul", {}, ...unusual.map((w) => el("li", {},
        el("span", { class: "muted", text: `${stamp(w.ts_ms)} ` }), w.text)))));
  }
  if (ops.incidents.length) {
    more.append(el("details", {}, el("summary", { text: `Incident log (${ops.incidents.length})` }),
      el("ol", { class: "incident-log" }, ...ops.incidents.map((e) => el("li", { class: `incident ${e.kind}` },
        el("strong", { text: `${stamp(e.ts * 1000)} ${e.monitor} · ${INCIDENT_TEXT[e.kind] ?? e.kind}: ` }),
        e.text.split("\n")[0])))));
  }
  state.knowledge = ops.knowledge;
  renderKnowledge();
  // What other people's agents shared with their tasks here, waiting for you (#1551).
  await loadReceivedKnowledge();
}

/** How monitor `m` is doing, as its line says it: misconfigured (it can't run), incident,
 * failing, up or unknown (not checked yet). */
function monitorLook(m) {
  return m.problem ? "misconfigured" : m.open_incident ? "incident" : m.last_ok === false ? "failing" : m.last_ok ? "up" : "unknown";
}

/** Health's monitors (state.ops), as its toolbar (ui/pane-sections.js) filters and sorts them,
 * each carrying what the pane's find bar (ui/pane-find.js) reads. */
function renderMonitors() {
  const monitors = state.ops?.monitors ?? [];
  const shown = typeof paneSectionShow === "function" ? paneSectionShow("health", monitors, renderMonitors) : monitors;
  const list = $("#monitor-list");
  list.replaceChildren(...shown.map((m) => {
    const look = monitorLook(m);
    const [cls, label] = {
      up: ["done", "Up"], failing: ["failed", "Failing"], incident: ["failed", "Incident"],
      unknown: ["skipped", "Unknown"], misconfigured: ["cancelled", "Can't run"],
    }[look];
    const what = m.check ? `${m.share}:${m.check} ${everyText(m.every_secs)}` : null;
    const numbers = m.problem ? "not checked"
      : `${m.availability == null ? "no data yet" : `${m.availability.toFixed(2)}%`} · SLO ${m.slo}%${m.meets_slo === false ? " missed" : ""}${m.p95_ms != null ? ` · p95 ${m.p95_ms} ms` : ""}`;
    const line = el("li", { class: `monitor ${look}`, "data-monitor": m.name },
      el("span", { class: "dot", "aria-hidden": "true" }),
      el("span", { class: "name", text: m.name }),
      el("span", { class: "muted small", text: [what, numbers].filter(Boolean).join(" · ") }),
      el("span", { class: `tag ${cls}`, text: label }),
      el("button", {
        type: "button", class: "icon-btn", title: `Remove monitor ${m.name}`, "aria-label": `Remove monitor ${m.name}`,
        onclick: () => removeMonitor(m.name),
      }, icon(ICONS.trash)),
      m.problem ? el("span", { class: "problem", text: `${m.problem[0].toUpperCase()}${m.problem.slice(1)}. Give the folder its check back, or remove the monitor.` }) : null);
    return typeof paneFindTag === "function" ? paneFindTag(line, paneFindMonitorRecord(m, look)) : line;
  }));
  if (monitors.length && !shown.length) list.append(paneSectionNone());
}

/** Knowledge's topics (state.knowledge), as its toolbar (ui/pane-sections.js) filters and sorts
 * them, each carrying what the pane's find bar (ui/pane-find.js) reads. */
function renderKnowledge() {
  const topics = state.knowledge ?? [];
  $("#kb-count").textContent = topics.length;
  const shown = typeof paneSectionShow === "function" ? paneSectionShow("knowledge", topics, renderKnowledge) : topics;
  const kb = $("#kb-list");
  kb.replaceChildren(...(topics.length ? shown.map((k, i) => {
    // Imported from Microsoft 365: its labels decide which peers it may go to.
    const origin = knowledgeOrigin(k.workiq);
    const cut = k.cut && !k.tsg;
    const line = el("li", { "data-topic": k.name },
      listOpener(`kb-about-${i}`, () => openTopic(k.name),
        `Open knowledge topic${origin ? ` (${origin.text})` : ""}, ${sharingSummary(k.sharing)}${cut ? ", cut to fit the size kept" : ""}`,
      el("span", { class: "task-title", text: k.name }),
      el("span", { class: "kb-facts" },
        origin ? el("span", { class: "muted small kb-origin", title: origin.title, text: origin.text }) : null,
        // Who plan steps may give it to (#1551).
        sharingBadge(k.sharing, "topic", k.name),
        k.tsg ? el("span", { class: `badge ${k.tsg.status === "active" ? "ok" : "neutral"}`, text: `TSG · ${k.tsg.status}` })
          : el("span", { class: "muted small", text: `${k.chars} chars` }),
        cut ? el("span", { class: "badge cut", title: "Cut at import to stay within the size kept: the topic ends with a line saying where and about how much wasn't kept.", text: "cut" }) : null)));
    return typeof paneFindTag === "function" ? paneFindTag(line, paneFindKnowledgeRecord(k)) : line;
  }) :
    [el("li", { class: "empty" }, "Nothing yet. Try the ", el("strong", { text: "discover" }), " playbook on an existing project.")]));
  if (topics.length && !shown.length) kb.append(paneSectionNone());
}

/** A Knowledge or Skills line's button, opening its topic or skill with `onclick`, and its
 * description. The button is named by what it shows (`shown`), as WCAG 2.5.3 (axe's
 * label-content-name-mismatch) wants; the rest it says (`about`: what it opens, where it came
 * from, who it goes to) is its description, by reference to a hidden element (`id`), so it is
 * read only as that. */
function listOpener(id, onclick, about, ...shown) {
  return [
    el("button", { type: "button", class: "run-open", onclick, "aria-describedby": id }, ...shown),
    el("span", { id, hidden: true, text: about }),
  ];
}

/** What the Health card says of the mains Fix main first watches (#1879, `fix_main` of
 * /api/ops): each repository whose main is failing, "main is failing (#7): plan 41, 2 pull
 * requests held", and each flaky issue whose plan hasn't ended, "flaky: #8", each with its
 * issue on GitHub; none without one. */
function fixMainHealthNode(lines) {
  if (!lines?.length) return null;
  return el("ul", { class: "fix-main-list", "aria-label": "Fix main first" },
    ...lines.map((line) => el("li", { class: `fix-main ${line.verdict === "real" ? "real" : "flaky"}` },
      el("span", { class: "name", text: line.repo }),
      el("span", { class: "fix-main-text", text: line.text }),
      externalLink(line.url, `Issue #${line.issue}`, `Issue #${line.issue} of ${line.repo}, on GitHub`,
        { class: "issue-link" }))));
}

/** How often a monitor runs its check ("every minute", "every 5 min"). */
function everyText(secs) {
  if (secs % 3600 === 0) return secs === 3600 ? "every hour" : `every ${secs / 3600} h`;
  if (secs % 60 === 0) return secs === 60 ? "every minute" : `every ${secs / 60} min`;
  return `every ${secs} s`;
}

async function removeMonitor(name) {
  const ok = await confirmDialog({
    title: `Remove monitor ${name}?`,
    body: "This agent stops running its check, and closes its open incidents. Its history stays in the incident log and ops reports.",
    confirm: "Remove monitor",
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  try {
    await api(`/api/monitors/${encodeURIComponent(name)}`, { method: "DELETE" });
    await loadOps({ settle: true });
    // Its row (and the button that removed it) is gone: focus stays in the panel.
    $("#add-monitor-btn").focus();
    toast(`Monitor ${name} removed`);
  } catch (err) {
    toast(err.message, "error");
  }
}

/** The folder picked in the monitor dialog, with its checks (name → command). */
function monitorFolder() {
  return (state.ops?.checks ?? []).find((f) => f.folder === $("#monitor-share").value);
}

async function openMonitorDialog() {
  // Fresh: a check may have been added in a terminal since.
  await loadOps({ refresh: true }).catch(() => {});
  prepareDialog("#monitor-dialog");
  $("#monitor-form").reset();
  $("#monitor-error").textContent = "";
  $("#monitor-name").removeAttribute("aria-invalid");
  $("#monitor-slo").removeAttribute("aria-invalid");
  delete $("#monitor-name").dataset.typed;
  const folders = state.ops?.checks ?? [];
  // Monitors run a folder's check: without one there is nothing to pick yet.
  $("#monitor-none").hidden = folders.length > 0;
  $("#monitor-fields").hidden = !folders.length;
  $("#monitor-submit").hidden = !folders.length;
  $("#monitor-cancel").textContent = folders.length ? "Cancel" : "Close";
  $("#monitor-share").replaceChildren(...folders.map((f) => el("option", { value: f.folder, text: f.folder })));
  renderMonitorChecks();
  $("#monitor-dialog").showModal();
  (folders.length ? $("#monitor-name") : $("#monitor-cancel")).focus();
}

function renderMonitorChecks() {
  const names = Object.keys(monitorFolder()?.checks ?? {});
  $("#monitor-check").replaceChildren(...names.map((n) => el("option", { value: n, text: n })));
  // A health check is the usual thing to watch.
  const health = names.find((n) => /health|ping|smoke|status/i.test(n));
  if (health) $("#monitor-check").value = health;
  renderMonitorCommand();
}

function renderMonitorCommand() {
  const command = monitorFolder()?.checks?.[$("#monitor-check").value];
  $("#monitor-command").textContent = command ? `Runs: ${command}` : "";
  // Until a name is typed, it follows what is checked.
  const name = $("#monitor-name");
  if (!name.dataset.typed && command) name.value = `${$("#monitor-share").value}-${$("#monitor-check").value}`.slice(0, 64);
}

async function submitMonitor(e) {
  e.preventDefault();
  const nameInput = $("#monitor-name");
  const sloInput = $("#monitor-slo");
  nameInput.removeAttribute("aria-invalid");
  sloInput.removeAttribute("aria-invalid");
  const name = nameInput.value.trim();
  const slo = Number(sloInput.value);
  if (!/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/.test(name)) {
    nameInput.setAttribute("aria-invalid", "true");
    $("#monitor-error").textContent = "Name the monitor with letters, digits, '-', '_' and '.' (not starting with '.').";
    nameInput.focus();
    return;
  }
  if (sloInput.value === "" || !(slo >= 0 && slo <= 100)) {
    sloInput.setAttribute("aria-invalid", "true");
    $("#monitor-error").textContent = "The availability objective is a percentage from 0 to 100, e.g. 99.5.";
    sloInput.focus();
    return;
  }
  const submit = $("#monitor-submit");
  if (buttonBusy(submit)) return;
  const restore = markBusy(submit, "Adding…");
  try {
    await api("/api/monitors", {
      method: "POST",
      body: JSON.stringify({
        name, share: $("#monitor-share").value, check: $("#monitor-check").value,
        every_secs: Number($("#monitor-every").value), fail_after: Number($("#monitor-fail-after").value), slo,
      }),
    });
    $("#monitor-dialog").close();
    toast(`Monitor ${name} added: its first check runs within seconds`);
  } catch (err) {
    $("#monitor-error").textContent = err.message;
  } finally {
    restore();
  }
}

// Whether the last import from Microsoft 365 worked: the dialog then opens empty, else with
// what was typed.
let kbImported = false;
// The import dialog's fields that say they are invalid until the owner changes them.
const KB_IMPORT_FIELDS = ["#kb-import-topic", "#kb-import-query", "#kb-import-chars", "#kb-import-results"];

/** The import's sources, as a step's workiq= takes them: all of Microsoft 365 (the default),
 * or some of it. */
function renderKbImportSources() {
  $("#kb-import-sources").replaceChildren(...planText.WORKIQ_SOURCES.map(([name, what]) =>
    el("label", { class: "check" },
      el("input", { type: "checkbox", value: name, checked: name === "all" }),
      el("span", { text: `${what[0].toUpperCase()}${what.slice(1)}` }))));
}

/** Checking all clears the other sources, and checking another clears all (as in workiq=). */
function onKbImportSource(e) {
  const boxes = [...$("#kb-import-sources").querySelectorAll("input")];
  const have = boxes.filter((b) => b !== e.target && b.checked).map((b) => b.value);
  const now = planText.toggleSource(have, e.target.value, e.target.checked);
  for (const b of boxes) b.checked = now.includes(b.value);
}

function openKbImport() {
  prepareDialog("#kb-import-dialog");
  if (kbImported) $("#kb-import-form").reset();
  kbImported = false;
  $("#kb-import-result").replaceChildren();
  $("#kb-import-error").textContent = "";
  $("#kb-import-cancel").textContent = "Cancel";
  for (const id of KB_IMPORT_FIELDS) $(id).removeAttribute("aria-invalid");
  $("#kb-import-dialog").showModal();
  $("#kb-import-topic").focus();
}

/** What the import says beyond its counts: the less relevant results left out as asked, and
 * where the text was cut to stay within the size kept. */
function kbImportNotes(res) {
  const notes = [];
  if (res.not_asked) {
    notes.push(`${res.not_asked} less relevant result${res.not_asked === 1 ? " was" : "s were"} left out, as you asked.`);
  }
  if (res.cut) notes.push(res.cut);
  return notes.join(" ");
}

/** Imports what Work IQ finds in Microsoft 365 as a knowledge topic, marked with where it came
 * from, and says how many results were kept, with their labels, and withheld, and where the
 * text was cut to stay within the size kept. */
async function submitKbImport(e) {
  e.preventDefault();
  const button = $("#kb-import-submit");
  if (button.disabled) return;
  const dialog = $("#kb-import-dialog");
  const error = $("#kb-import-error");
  const result = $("#kb-import-result");
  const topicInput = $("#kb-import-topic");
  const queryInput = $("#kb-import-query");
  const charsInput = $("#kb-import-chars");
  const resultsInput = $("#kb-import-results");
  kbImported = false;
  error.textContent = "";
  result.replaceChildren();
  for (const id of KB_IMPORT_FIELDS) $(id).removeAttribute("aria-invalid");
  const topic = topicInput.value.trim();
  const query = queryInput.value.trim();
  const from = [...$("#kb-import-sources").querySelectorAll("input:checked")].map((b) => b.value);
  const replace = $("#kb-import-replace").checked;
  const chars = charsInput.value.trim();
  const results = resultsInput.value.trim();
  const refuse = (input, text, invalid = true) => {
    error.textContent = text;
    if (invalid) input.setAttribute("aria-invalid", "true");
    input.focus();
  };
  if (!/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/.test(topic)) {
    refuse(topicInput, "Name the topic with letters, digits, '-', '_' and '.' (not starting with '.').");
    return;
  }
  if (!replace && (state.knowledge ?? []).some((k) => k.name === topic)) {
    refuse(topicInput, `There is a topic ${topic} already: check "Replace the topic if it exists" to overwrite it, or name another one.`);
    return;
  }
  if (!query) {
    refuse(queryInput, "Say what to look for in your Microsoft 365.");
    return;
  }
  if (!from.length) {
    refuse($("#kb-import-sources input"), "Check where to look: all of your Microsoft 365, or some of it.", false);
    return;
  }
  if (!/^\d+$/.test(chars) || Number(chars) < 1000 || Number(chars) > 64000) {
    refuse(charsInput, "Keep from 1,000 to 64,000 characters (16,000 by default).");
    return;
  }
  if (results && (!/^\d+$/.test(results) || Number(results) < 1)) {
    refuse(resultsInput, "Ask for at least 1 result, or leave it empty to keep all that fit.");
    return;
  }
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Importing…");
  let imported = false;
  try {
    const res = await api("/api/kb/import/workiq", {
      method: "POST",
      body: JSON.stringify({
        topic, query, from: from.join(","), replace,
        max_chars: Number(chars), max_results: results ? Number(results) : null,
      }),
    });
    imported = true;
    kbImported = true;
    const counts = workiqCounts(res.kept, res.labels, res.withheld);
    const fallback = res.fallback_note ? ` ${res.fallback_note}` : "";
    const notes = kbImportNotes(res);
    if (dialog.open) {
      result.replaceChildren(el("strong", { text: `Imported ${res.topic}` }), `: ${counts}.${fallback} Plan steps use it with `,
        el("span", { class: "mono", text: `context=${res.topic}` }), ".", notes ? ` ${notes}` : "");
      $("#kb-import-cancel").textContent = "Close";
    } else {
      toast(`Imported ${res.topic} from Microsoft 365: ${counts}${fallback || notes ? `.${fallback}` : ""}${notes ? ` ${notes}` : ""}`);
    }
    await loadOps({ settle: true }).catch((err) => toast(err.message, "error"));
  } catch (err) {
    // The route words its error to follow a colon; here it is a sentence of its own.
    const message = asSentence(err.message);
    // Closed while it ran: the error is the toast's.
    if (dialog.open) error.textContent = message;
    else toast(message, "error");
  } finally {
    restore();
    button.textContent = "Import topic";
    if (dialog.open && focusLost()) (imported ? $("#kb-import-cancel") : button).focus();
  }
}

/** The Skills list and Plugins & tools share the agent's listing, checked for terminal edits. */
async function readSkills() {
  return api("/api/skills");
}

async function loadSkills() {
  const request = loadSkills.request = (loadSkills.request ?? 0) + 1;
  const res = await readSkills();
  if (request !== loadSkills.request) return null;
  state.skills = res.skills;
  state.agents = res.agents ?? [];
  renderSkills();
  return res;
}

/** Opening Skills reads the list again: the summary may already have loaded before a terminal
 * save, which sends no event. */
async function skillsToggled(event) {
  if (!event.currentTarget.open) return;
  // A load still under way would share the skills it read before the save.
  currentLoad()?.reads.delete("/api/skills");
  // A read the sign-in's end stopped adds no toast: the banner says so.
  await loadSkills().catch((err) => { if (!authLost) toast(err.message, "error"); });
}

/** The Skills list (state.skills), as its toolbar (ui/pane-sections.js) filters and sorts it,
 * each skill carrying what the pane's find bar (ui/pane-find.js) reads. */
function renderSkills() {
  const skills = state.skills ?? [];
  $("#skills-summary").textContent = `Skills (${skills.length})`;
  const shown = typeof paneSectionShow === "function" ? paneSectionShow("skills", skills, renderSkills) : skills;
  // Your own skills show who plan steps may give them to (#1551); others go wherever named.
  const list = $("#skill-list");
  list.replaceChildren(...shown.map((s, i) => {
    const line = el("li", { "data-skill": s.name },
      listOpener(`skill-about-${i}`, () => openSkill(s.name),
        `Open skill${s.source === "profile" ? `, ${sharingSummary(s.sharing)}` : ""}`,
      el("span", { class: "task-title", text: s.name }),
      el("span", { class: "kb-facts" },
        el("span", { class: `badge ${s.source === "profile" ? "ok" : "neutral"}`, text: s.source }),
        s.source === "profile" ? sharingBadge(s.sharing, "skill") : null)),
      el("div", { class: "muted small", text: s.description }));
    return typeof paneFindTag === "function" ? paneFindTag(line, paneFindSkillRecord(s)) : line;
  }));
  if (skills.length && !shown.length) list.append(paneSectionNone());
}

/** Reset the shared dialog before showing a run, a skill or a topic. */
function runDialogFor(title) {
  const dialog = prepareDialog("#run-dialog");
  dialog.runLoad = null;
  dialog.removeAttribute("aria-describedby");
  hideTopicDelete();
  $("#run-h").textContent = title;
  $("#run-verdict").textContent = "";
  $("#run-verdict").removeAttribute("data-pass");
  $("#run-released-waits").replaceChildren();
  $("#run-tracked").hidden = true;
  $("#run-tracked").replaceChildren();
  $("#run-pulls").hidden = true;
  $("#run-pulls").replaceChildren();
  $("#run-resume").hidden = true;
  $("#run-resume").replaceChildren();
  $("#run-signatures").replaceChildren();
  $("#run-prototypes").replaceChildren();
  $("#run-workiq").hidden = true;
  $("#run-workiq").replaceChildren();
  $("#run-graph").hidden = true;
  $("#run-e2e").hidden = true;
  $("#run-e2e-view").replaceChildren();
  $("#run-perf").hidden = true;
  $("#run-perf-view").replaceChildren();
  $("#run-download").hidden = true;
  $("#run-report").removeAttribute("aria-busy");
  $("#run-report").replaceChildren();
}

async function openSkill(name) {
  try {
    const res = await api(`/api/skills/${encodeURIComponent(name)}`);
    runDialogFor(`Skill: ${name}`);
    $("#run-report").replaceChildren(markdownShown.skill(res.text));
    showSharing("skill", name, res);
    // Only your own skills have a sharing scope (or one that can't be read).
    showSkillEditButton(name, Boolean(res.sharing || res.sharing_error));
    $("#run-dialog").showModal();
    $("#run-close").focus();
  } catch (err) {
    toast(err.message, "error");
  }
}

/** The run dialog's Edit (your own skill `name`, `own`) or Customize (a built-in or plugin
 * skill): it loads the skill into the form of Plugins & tools › Skills (editSkill, tools.js). */
function showSkillEditButton(name, own) {
  const button = $("#run-edit-skill");
  const verb = own ? "Edit" : "Customize";
  button.textContent = verb;
  button.setAttribute("aria-label", `${verb} skill ${name}`);
  button.onclick = () => editSkill(name, own);
  button.hidden = false;
}

/** The lessons of plan-lessons in the run dialog's `report`, newest first, as GET
 * /api/kb/plan-lessons answered them (`lessons`, kept up to date for Delete topic's count):
 * each with where it came from, how often later runs confirmed and contradicted it and
 * whether the drafter reads it, and Useful, Not useful, Pin (toggles) and Delete lesson.
 * Above them, Add lesson takes one in the owner's words. Changes redraw the lessons in
 * place, keeping the focus where it was. */
function showPlanLessons(report, lessons) {
  const reading = {
    reads: "The drafter reads it.",
    pinned: "Pinned: the drafter always reads it, before the others.",
    not_useful: "You marked it not useful: the drafter doesn't read it.",
    contradicted: "Contradicted more often than confirmed: the drafter doesn't read it until you mark it useful or pin it.",
    beyond_limit: "The drafter doesn't read it now: it reads 20, pinned ones first, then the most confirmed and the newest.",
  };
  const counts = (l) => (l.confirmed || l.contradicted
    ? `Confirmed by ${nOf(l.confirmed, "later run")}, contradicted by ${nOf(l.contradicted, "later run")}.`
    : "No later run has confirmed or contradicted it yet.");
  const empty = el("p", { class: "muted small", text: "No planning lessons kept." });
  const error = el("p", { class: "form-error lesson-error", role: "alert" });
  const list = el("ul", { class: "lesson-list", role: "list" });
  const shown = new Map();
  const toggle = (text, about) => el("button", {
    type: "button", class: "btn small", text, "aria-pressed": "false", "aria-label": `${text}: ${about}`,
  });

  /** The lessons as the agent answered them now: rows update in place, new ones go first. */
  const sync = (fresh) => {
    lessons.splice(0, lessons.length, ...fresh);
    const ids = new Set(fresh.map((l) => l.id));
    for (const [id, item] of shown) {
      if (ids.has(id)) continue;
      item.row.remove();
      shown.delete(id);
    }
    for (const lesson of [...fresh].reverse()) {
      const item = shown.get(lesson.id);
      if (item) item.update(lesson);
      else list.prepend(lessonRow(lesson).row);
    }
    empty.hidden = fresh.length > 0;
  };

  function lessonRow(lesson) {
    const about = lesson.text.length > 60 ? `${lesson.text.slice(0, 60)}…` : lesson.text;
    const source = el("p", { class: "muted small" });
    const said = el("p", { class: "muted small" });
    const useful = toggle("Useful", about);
    const notUseful = toggle("Not useful", about);
    const pin = toggle("Pin", about);
    const remove = el("button", {
      type: "button", class: "btn small", text: "Delete lesson", "aria-label": `Delete lesson: ${about}`,
    });
    const row = el("li", {}, el("p", { class: "lesson-text", text: lesson.text }), source, said,
      el("div", { class: "lesson-actions", role: "group", "aria-label": `Your say on: ${about}` },
        useful, notUseful, pin, remove));
    const item = { row, lesson };
    item.update = (fresh) => {
      item.lesson = fresh;
      const date = Date.parse(fresh.date.replace(" ", "T") + "Z");
      const when = Number.isFinite(date) ? ` · ${stamp(date)}` : "";
      source.textContent = `${fresh.by_owner ? "Added by you" : `Run ${fresh.run}`}${when}`;
      said.textContent = [counts(fresh), reading[fresh.drafter]].filter(Boolean).join(" ");
      useful.setAttribute("aria-pressed", String(fresh.feedback === "useful"));
      notUseful.setAttribute("aria-pressed", String(fresh.feedback === "not_useful"));
      pin.setAttribute("aria-pressed", String(Boolean(fresh.pinned)));
    };
    item.update(lesson);
    shown.set(lesson.id, item);

    const send = async (button, body) => {
      if (buttonBusy(button)) return;
      error.textContent = "";
      const restore = markBusy(button, "Saving…");
      try {
        const res = await api(`/api/kb/plan-lessons/${encodeURIComponent(item.lesson.id)}`, {
          method: "PUT", body: JSON.stringify(body),
        });
        sync(res.lessons);
      } catch (err) {
        error.textContent = err.message;
      } finally {
        restore();
        if (report.contains(button) && focusLost()) button.focus();
      }
    };
    useful.addEventListener("click", () =>
      send(useful, { feedback: item.lesson.feedback === "useful" ? "none" : "useful" }));
    notUseful.addEventListener("click", () =>
      send(notUseful, { feedback: item.lesson.feedback === "not_useful" ? "none" : "not_useful" }));
    pin.addEventListener("click", () => send(pin, { pinned: !item.lesson.pinned }));
    remove.onclick = async () => {
      if (buttonBusy(remove)) return;
      if (!(await confirmDialog({
        title: "Delete this lesson?",
        body: `The drafter will no longer read it.${item.lesson.by_owner ? "" : " The original run report stays as it was."}`,
        confirm: "Delete lesson", danger: true, irreversible: true,
      }))) return;
      if (buttonBusy(remove)) return;
      error.textContent = "";
      const restore = markBusy(remove, "Deleting…");
      try {
        await api(`/api/kb/plan-lessons/${encodeURIComponent(item.lesson.id)}`, { method: "DELETE" });
        // Delete topic says how many lessons are left.
        const at = lessons.findIndex((l) => l.id === item.lesson.id);
        if (at >= 0) lessons.splice(at, 1);
        shown.delete(item.lesson.id);
        if (report.contains(row)) {
          row.remove();
          empty.hidden = list.children.length > 0;
          $("#run-close").focus();
        }
      } catch (err) {
        error.textContent = err.message;
        restore();
        if (report.contains(remove)) remove.focus();
      }
    };
    return item;
  }

  const input = el("input", {
    type: "text", id: "lesson-new", maxlength: "300", autocomplete: "off",
    "aria-describedby": "lesson-new-hint lesson-new-error",
  });
  const addError = el("p", { class: "form-error", id: "lesson-new-error", role: "alert" });
  const add = el("button", { type: "submit", class: "btn small primary", text: "Add lesson" });
  const submit = async (event) => {
    event.preventDefault();
    if (buttonBusy(add)) return;
    addError.textContent = "";
    input.removeAttribute("aria-invalid");
    if (!input.value.trim()) {
      addError.textContent = "Write the lesson first.";
      input.setAttribute("aria-invalid", "true");
      input.focus();
      return;
    }
    const restore = markBusy(add, "Adding…");
    try {
      const res = await api("/api/kb/plan-lessons", { method: "POST", body: JSON.stringify({ text: input.value }) });
      sync(res.lessons);
      input.value = "";
      toast("Added the lesson: the drafter reads it with the others");
    } catch (err) {
      addError.textContent = err.message;
      input.setAttribute("aria-invalid", "true");
    } finally {
      restore();
      if (report.contains(input) && focusLost()) input.focus();
    }
  };
  const form = el("form", { class: "lesson-add", novalidate: true, onsubmit: submit },
    el("div", { class: "field" },
      el("label", { for: "lesson-new", text: "New lesson" }),
      input,
      el("p", {
        class: "muted small", id: "lesson-new-hint",
        text: "One line in your own words, up to 300 characters, for the drafter to read with the lessons runs taught. Pin it to have it read first.",
      }),
      addError),
    el("div", { class: "form-actions" }, add));

  for (const lesson of lessons) list.append(lessonRow(lesson).row);
  empty.hidden = lessons.length > 0;
  report.replaceChildren(form, error, empty, list);
}

/** The owner's decisions (owner-decisions) in the run dialog's `report`, in the topic's order,
 * as GET /api/kb/owner-decisions answered them (`decisions`): each one's words, then when and
 * where it was said, with Edit decision, which puts its words in a field in their place (Save
 * decision or Cancel), and Delete decision, confirmed first. There is no Add: a lead
 * proposes one from the owner's words, kept once they approve it. Every word is set as text.
 * Changes redraw the decisions in place, keeping an edit under way in another one. */
function showOwnerDecisions(report, decisions) {
  const intro = el("p", {
    class: "muted small",
    text: "What you decided, one a line: the leads and the plan drafter read them first. A lead adds or changes one only once you approve it in its session.",
  });
  const empty = el("p", {
    class: "muted small",
    text: "No decisions kept. When you decide something in a lead session, its lead proposes keeping it in your words, and it is kept here once you approve.",
  });
  const error = el("p", { class: "form-error lesson-error decision-error", role: "alert" });
  const list = el("ul", { class: "lesson-list decision-list", role: "list", "aria-label": "Your decisions" });
  const shown = new Map();

  /** The decisions as the agent answered them now: those kept stay as they are (an edit under
   * way too), new ones go in their place and those gone go. */
  const sync = (fresh) => {
    const ids = new Set(fresh.map((d) => d.id));
    for (const [id, item] of shown) {
      if (ids.has(id)) continue;
      item.row.remove();
      shown.delete(id);
    }
    const rows = fresh.map((d) => (shown.get(d.id) ?? decisionRow(d)).row);
    if (rows.some((row, i) => list.children[i] !== row)) {
      const focused = document.activeElement;
      list.replaceChildren(...rows);
      if (focused !== document.activeElement && list.contains(focused)) focused.focus();
    }
    empty.hidden = fresh.length > 0;
  };

  function decisionRow(decision) {
    const about = decision.text.length > 60 ? `${decision.text.slice(0, 60)}…` : decision.text;
    const id = `decision-${decision.id}`;
    const at = Date.parse(`${decision.date.replace(" ", "T")}Z`);
    const words = el("p", { class: "lesson-text", text: decision.text });
    const said = el("p", { class: "muted small" }, "Said ",
      Number.isFinite(at) ? el("time", { text: stamp(at) }) : `${decision.date} UTC`, `, ${decision.said}`);
    const edit = el("button", {
      type: "button", class: "btn small", text: "Edit decision", "aria-label": `Edit decision: ${about}`,
      "aria-expanded": "false", "aria-controls": `${id}-form`,
    });
    const remove = el("button", {
      type: "button", class: "btn small", text: "Delete decision", "aria-label": `Delete decision: ${about}`,
    });
    const actions = el("div", { class: "lesson-actions", role: "group", "aria-label": `Your say on: ${about}` }, edit, remove);
    const input = el("input", {
      type: "text", id: `${id}-text`, maxlength: "300", autocomplete: "off",
      "aria-describedby": `${id}-hint ${id}-error`,
    });
    const formError = el("p", { class: "form-error", id: `${id}-error`, role: "alert" });
    const cancel = el("button", { type: "button", class: "btn small", text: "Cancel" });
    const save = el("button", { type: "submit", class: "btn small primary", text: "Save decision" });
    const form = el("form", { class: "decision-edit", id: `${id}-form`, novalidate: true, hidden: true },
      el("div", { class: "field" },
        el("label", { for: `${id}-text`, text: "Decision" }),
        input,
        el("p", {
          class: "muted small", id: `${id}-hint`,
          text: "One line in your own words, up to 300 characters. Saving dates it now, said on the Knowledge page.",
        }),
        formError),
      el("div", { class: "form-actions" }, cancel, save));
    const row = el("li", {}, words, said, actions, form);
    const item = { row, edit };
    shown.set(decision.id, item);

    const editing = (on) => {
      words.hidden = on;
      actions.hidden = on;
      form.hidden = !on;
      edit.setAttribute("aria-expanded", String(on));
    };
    edit.addEventListener("click", () => {
      input.value = decision.text;
      formError.textContent = "";
      input.removeAttribute("aria-invalid");
      editing(true);
      input.focus();
    });
    cancel.addEventListener("click", () => {
      editing(false);
      edit.focus();
    });
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (save.disabled) return;
      formError.textContent = "";
      input.removeAttribute("aria-invalid");
      if (!input.value.trim()) {
        formError.textContent = "Write the decision in a few words first.";
        input.setAttribute("aria-invalid", "true");
        input.focus();
        return;
      }
      // Unchanged, it keeps its date and where it was said.
      if (input.value.trim() === decision.text) {
        editing(false);
        edit.focus();
        return;
      }
      if (buttonBusy(save)) return;
      const restore = markBusy(save, "Saving…");
      const release = holdButtons([cancel]);
      try {
        const res = await api(`/api/kb/owner-decisions/${encodeURIComponent(decision.id)}`, {
          method: "PUT", body: JSON.stringify({ text: input.value }),
        });
        error.textContent = "";
        sync(res.decisions);
        toast("Saved the decision: the leads and the plan drafter read it as you wrote it");
        if (report.contains(list)) shown.get(res.changed)?.edit.focus();
      } catch (err) {
        formError.textContent = err.message;
        if (err.status === 400) input.setAttribute("aria-invalid", "true");
        if (report.contains(input)) input.focus();
      } finally {
        restore();
        release();
      }
    });
    remove.addEventListener("click", async () => {
      if (buttonBusy(remove)) return;
      if (!(await confirmDialog({
        title: `Delete the decision “${about}”?`,
        body: "The leads and the plan drafter no longer read it. Your other decisions stay as they are.",
        confirm: "Delete decision", danger: true, irreversible: true,
      }))) return;
      if (buttonBusy(remove)) return;
      error.textContent = "";
      const restore = markBusy(remove, "Deleting…");
      try {
        const res = await api(`/api/kb/owner-decisions/${encodeURIComponent(decision.id)}`, { method: "DELETE" });
        sync(res.decisions);
        toast("Deleted the decision");
        if (report.contains(list)) $("#run-close").focus();
      } catch (err) {
        error.textContent = err.message;
        restore();
        if (report.contains(remove)) remove.focus();
      }
    });
    return item;
  }

  for (const decision of decisions) list.append(decisionRow(decision).row);
  empty.hidden = decisions.length > 0;
  report.replaceChildren(intro, error, empty, list);
}

async function openTopic(topic) {
  try {
    const res = await api(`/api/kb/${encodeURIComponent(topic)}`);
    runDialogFor(`Knowledge: ${topic}`);
    if (res.lessons) showPlanLessons($("#run-report"), res.lessons);
    else if (res.decisions) showOwnerDecisions($("#run-report"), res.decisions);
    else $("#run-report").replaceChildren(markdownShown.topic(res.text));
    shownTopic = topic;
    showSharing("topic", topic, res);
    // The owner's decisions are deleted one at a time: the agent refuses deleting them whole.
    if (!res.decisions) {
      const remove = $("#run-delete-topic");
      remove.hidden = false;
      remove.onclick = () => deleteTopic(topic, res, remove);
    }
    $("#run-dialog").showModal();
    $("#run-close").focus();
  } catch (err) {
    toast(err.message, "error");
  }
}

// The knowledge topic the run dialog shows, which its Delete topic deletes (null: none).
let shownTopic = null;

/** Hides Delete topic, its error, a skill's Edit and the Sharing box: the run dialog shows no
 * knowledge topic (or skill) now. */
function hideTopicDelete() {
  shownTopic = null;
  const remove = $("#run-delete-topic");
  remove.hidden = true;
  remove.restoreBusy?.();
  remove.restoreBusy = null;
  remove.textContent = "Delete topic";
  remove.onclick = null;
  const edit = $("#run-edit-skill");
  edit.hidden = true;
  edit.onclick = null;
  $("#run-delete-error").textContent = "";
  hideSharing();
}

/** What deleting the knowledge topic `topic` loses, for its confirmation (`res`: what
 * GET /api/kb/{topic} answered): its size, and the stand-in topics that answer from it,
 * saying which of them then only take messages until they are changed. */
function topicDeleteText(topic, res) {
  const size = res.lessons ? nOf(res.lessons.length, "planning lesson") : nOf(res.chars, "character");
  const tsg = (state.knowledge ?? []).find((k) => k.name === topic)?.tsg;
  const said = [`It holds ${size}, deleted for good: plan steps and agents no longer get it as knowledge${tsg ? ", and monitors no longer fix incidents with it" : ""}. Run reports stay as they were.`];
  const names = (topics) => andList.format(topics.map((t) => t.name));
  const silenced = res.standin.filter((t) => t.takes_messages);
  const kept = res.standin.filter((t) => !t.takes_messages);
  if (silenced.length === 1) said.push(`The stand-in topic ${names(silenced)} answers from it and has nothing else to answer from: it then only takes messages until you change it.`);
  else if (silenced.length) said.push(`The stand-in topics ${names(silenced)} answer from it and have nothing else to answer from: they then only take messages until you change them.`);
  if (kept.length === 1) said.push(`The stand-in topic ${names(kept)} also answers from it, and keeps answering from the rest of what it has.`);
  else if (kept.length) said.push(`The stand-in topics ${names(kept)} also answer from it, and keep answering from the rest of what they have.`);
  if (res.standin_error) said.push(`Which stand-in topics answer from it isn't known: ${res.standin_error}.`);
  return said.join(" ");
}

/** Deletes the knowledge topic `topic` the run dialog shows (`res`: what it read), as
 * proofkin kb remove does, once confirmed. The dialog closes and the knowledge list redraws
 * without it, with focus on the panel's Import button; an error shows in the dialog, in the
 * server's words. */
async function deleteTopic(topic, res, button) {
  if (buttonBusy(button)) return;
  if (!(await confirmDialog({
    title: `Delete topic ${topic}?`, body: topicDeleteText(topic, res), confirm: "Delete topic",
    danger: true, irreversible: true,
  }))) return;
  const error = $("#run-delete-error");
  const dialog = $("#run-dialog");
  if (buttonBusy(button)) return;
  error.textContent = "";
  // Busy until it is done, or the dialog shows another topic (hideTopicDelete).
  button.restoreBusy = markBusy(button, "Deleting…");
  let done;
  try {
    done = await api(`/api/kb/${encodeURIComponent(topic)}`, { method: "DELETE" });
  } catch (err) {
    if (shownTopic !== topic) return toast(err.message, "error");
    button.restoreBusy?.();
    button.restoreBusy = null;
    if (!dialog.open) return toast(err.message, "error");
    error.textContent = err.message;
    button.focus();
    return;
  }
  // Closed while it ran: focus stays where it went.
  const refocus = shownTopic === topic && dialog.open;
  if (shownTopic === topic) {
    if (dialog.open) dialog.close();
    hideTopicDelete();
  }
  const silenced = done.standin.filter((t) => t.takes_messages).map((t) => t.name);
  const one = silenced.length === 1;
  toast(silenced.length
    ? `Deleted topic ${topic}: the stand-in topic${one ? "" : "s"} ${andList.format(silenced)} only take${one ? "s" : ""} messages until you change ${one ? "it" : "them"}`
    : `Deleted topic ${topic}`);
  if (typeof loadStandin === "function") loadStandin().catch(() => {});
  await loadOps({ settle: true }).catch((err) => toast(err.message, "error"));
  if (refocus) $("#kb-import-btn").focus();
}

