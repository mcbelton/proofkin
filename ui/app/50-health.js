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
  // The filter's words stay, and are looked for again in what changed.
  if (kbFilter().words) askKbFilter();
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

/** Knowledge's topics (state.knowledge), the ones that have the filter's words (kbFilter), as
 * its toolbar (ui/pane-sections.js) filters and sorts them, each carrying what the pane's find
 * bar (ui/pane-find.js) reads. */
function renderKnowledge() {
  const topics = state.knowledge ?? [];
  $("#kb-count").textContent = topics.length;
  const found = kbFiltered(topics);
  showKbFilter(topics, found);
  const shown = typeof paneSectionShow === "function"
    ? paneSectionShow("knowledge", found, renderKnowledge, { count: topics.length }) : found;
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
  if (topics.length && !found.length) {
    kb.append(el("li", { class: "empty muted small" }, "No topic has all the filter's words. Clear the filter to see them all."));
  } else if (topics.length && !shown.length) kb.append(paneSectionNone());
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

/** How many characters `text` has as the agent counts them: one for an emoji too. */
function countChars(text) {
  let chars = 0;
  for (const _ of text) chars++;
  return chars;
}

/** How many characters of a step's context= topic `name` would take with `text`, before it is
 * saved: as the agent puts it there (knowledge::section), under a heading and in an envelope
 * whose tags are escaped in the text. What only the agent takes out, secrets and hidden
 * characters, isn't: once saved, its answer's `context_chars` says the size. */
function topicContextChars(name, text) {
  const inside = text.trim()
    .replace(/<[\s\u200C\u200D]*\/[\s\u200C\u200D]*external_content\b/gi, "<\\/external_content")
    .replace(/<[\s\u200C\u200D]*external_content\b/gi, "<\\external_content");
  return countChars(`\n### Knowledge: ${name}\n<external_content source="knowledge:${name}">\n${inside}\n</external_content>\n`);
}

/** What to say of a topic that takes `contextChars` characters of a step's context= when that is
 * over the 24,000 there are (knowledge::MAX_CONTEXT_CHARS), or "". */
function topicTooLong(contextChars) {
  return contextChars > 24000
    ? "This is over the 24,000 characters a step's context= takes, with the lines the agent puts around it, so plan steps leave the topic out: shorten it, or split it into topics."
    : "";
}

/** A knowledge topic's text box, `id`, with its Markdown preview (ui/md-preview.js) and, as it
 * changes, the size the topic will keep, on the Markdown hint's line, with a note under it when
 * it is over what context= takes. The box starts at 8 lines and grows with its text. New
 * topic writes a topic with it, and Edit changes one: `name` gives the topic's name, and `whole`
 * the whole topic, whose size it is, for the box's text. Returns `node`, to show, `input`, the
 * text box, whose value a script may set, and `size`, which counts again. */
function topicEditor(id, name, whole) {
  const input = el("textarea", { id, class: "topic-text", rows: "8", spellcheck: "true", "aria-describedby": `${id}-size` });
  const size = el("p", { class: "muted small", id: `${id}-size` });
  const long = el("p", { class: "warn-text small", id: `${id}-long`, role: "status" });
  const node = el("div", { class: "field" }, el("label", { for: id, text: "Text" }), input, long);
  let sized = null;
  const show = () => {
    const text = whole(input.value);
    size.textContent = `Size: ${knowledgeChars(countChars(text))}`;
    const said = topicTooLong(topicContextChars(name(), text));
    // Said once as it goes over, not at every key.
    if (long.textContent !== said) long.textContent = said;
    // Its rows grow the box where the stylesheet's field-sizing can't. Hidden (in its preview),
    // its wraps can't be measured: the same text keeps the rows it had.
    if (input.clientHeight || input.value !== sized) sizeChatQuestion(input, 8);
    sized = input.value;
  };
  mdPreview.attach(input, { name: "the topic", shown: "topic", aside: size }).onValue = show;
  input.addEventListener("input", show);
  show();
  return { node, input, size: show };
}

/** Disables `form`'s fields (those `fields` selects), whose values a request sends, so that
 * nothing typed meanwhile is lost when it succeeds. Returns what enables them again. */
function holdFields(form, fields = "input, select, textarea") {
  const held = [...form.querySelectorAll(fields)].filter((field) => !field.disabled);
  for (const field of held) field.disabled = true;
  return () => {
    for (const field of held) field.disabled = false;
  };
}

/** The whole topic the agent keeps of `text` written in New topic (KnowledgeBase::write): with
 * the note of where it came from, after front matter of its own. */
function kbNewWhole(text) {
  const kept = text.trim();
  if (!kept) return "";
  const note = "<!-- source: added in the web UI -->";
  const front = kbFrontMatter(kept);
  return front ? `---\n${front.head}\n---\n${note}\n${front.body.trim()}\n` : `${note}\n${kept}\n`;
}

/** The New topic dialog's state: its text box and sharing fields (made with the dialog), whether
 * the owner chose a sharing (`shared`), whose sharing it shows (`like`, a topic that exists),
 * the refusal that shows until its field changes, a name the agent said is `taken`, whether Save
 * was pressed (`asked`), so that what is still empty is a problem too, whether it is `saving`,
 * what it `kept` from a save that failed once it was closed, and, once the topic is saved, its
 * `saved` name, answer and sharing. */
function kbNew() {
  kbNew.state ??= {
    shared: false, like: null, refused: null, taken: null, asked: false, saving: false, kept: false, saved: null,
  };
  return kbNew.state;
}

/** Where the new topic's text comes from: "write", "file" or "link". */
function kbNewSource() {
  return $("#kb-new-from").querySelector("input:checked")?.value ?? "write";
}

/** The field that holds the new topic's text, or says where it is: for a file, Choose a file,
 * as the file input itself isn't shown. */
function kbNewSourceField() {
  return { write: kbNew().editor.input, file: $("#kb-new-file-choose"), link: $("#kb-new-link") }[kbNewSource()];
}

/** What form field `field` holds now: the file picked, or the text typed. */
function kbNewValue(field) {
  return field.id === "kb-new-file-choose" ? $("#kb-new-file").files?.[0] ?? null : field.value.trim();
}

/** The topic called `name` that a new one would replace, if any. */
function kbNewExisting(name) {
  return (state.knowledge ?? []).find((k) => k.name === name) ?? (name && kbNew().taken === name ? { name } : null);
}

function showKbNewSource() {
  const source = kbNewSource();
  $("#kb-new-write").hidden = source !== "write";
  $("#kb-new-file-part").hidden = source !== "file";
  $("#kb-new-link-part").hidden = source !== "link";
}

/** Shows the file chosen for the new topic, by its name and size, with Remove; or none. */
function showKbNewFile() {
  const file = kbNewValue($("#kb-new-file-choose"));
  $("#kb-new-file-chosen").replaceChildren(...(file ? [el("strong", { text: file.name }), `, ${bytesText(file.size)}`] : []));
  $("#kb-new-file-remove").hidden = !file;
}

/** Wires New topic's drop area: Choose a file opens the picker, a file dropped there is chosen
 * as if picked, and Remove takes it back. Each counts as an edit of Choose a file, the control
 * that shows the file's problem and takes the focus; one that is too big says so at once. */
function setUpKbNewFile() {
  const dialog = $("#kb-new-dialog");
  const input = $("#kb-new-file");
  const choose = $("#kb-new-file-choose");
  const area = $("#kb-new-drop");
  const edited = () => {
    showKbNewFile();
    choose.dispatchEvent(new Event("input", { bubbles: true }));
    checkKbNew(choose);
  };
  choose.addEventListener("click", () => input.click());
  input.addEventListener("input", (e) => e.stopPropagation());
  input.addEventListener("change", edited);
  $("#kb-new-file-remove").addEventListener("click", () => {
    input.value = "";
    edited();
    choose.focus();
  });
  const over = (on) => area.classList.toggle("image-drop", on);
  const carriesFiles = (e) => [...(e.dataTransfer?.types ?? [])].includes("Files");
  // The whole dialog takes the drag: beside the area, the browser would open the file in place
  // of the page.
  dialog.addEventListener("dragover", (e) => {
    if (!carriesFiles(e)) return;
    e.preventDefault();
    const takes = area.contains(e.target) && !kbNew().saving;
    e.dataTransfer.dropEffect = takes ? "copy" : "none";
    over(takes);
  });
  area.addEventListener("dragleave", (e) => {
    if (!e.relatedTarget || !area.contains(e.relatedTarget)) over(false);
  });
  dialog.addEventListener("drop", (e) => {
    over(false);
    if (!carriesFiles(e)) return;
    e.preventDefault();
    if (!area.contains(e.target) || kbNew().saving || !e.dataTransfer.files.length) return;
    input.files = e.dataTransfer.files;
    edited();
  });
}

/** Until the owner chooses, Sharing shows what the topic gets: Own peers for a new one, and for
 * one that is replaced, the sharing it has, which it keeps. */
function showKbNewSharing() {
  const s = kbNew();
  if (s.shared) return;
  const existing = kbNewExisting($("#kb-new-name").value.trim());
  const like = existing?.name ?? null;
  if (like === s.like) return;
  s.like = like;
  s.sharing.fill(existing ? existing.sharing ?? { scope: "private" } : { scope: "own" });
  s.sharingNote.textContent = existing ? `Topic ${like} exists: this is its sharing now.` : "";
}

/** What is missing or wrong in the New topic form's fields now, in their order: [{ field, text,
 * empty }], `empty` when nothing was given yet. No text starts with its field's name: each shows
 * under its label. */
function kbNewProblems() {
  const { refused } = kbNew();
  const nameField = $("#kb-new-name");
  const name = nameField.value.trim();
  const problems = [];
  if (!/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/.test(name)) {
    problems.push({ field: nameField, text: "Use letters, digits, '-', '_' and '.', not starting with '.'.", empty: !name });
  } else if (sharingDecisions("topic", name)) {
    problems.push({ field: nameField, text: `${name} is kept for the decisions Proofkin learns from you: choose another name.` });
  }
  const field = kbNewSourceField();
  const value = kbNewValue(field);
  const wrong = {
    write: () => (value ? "" : "Write the topic's text."),
    file: () => (!value ? "Choose the file the text comes from."
      : value.size > 10 * 1024 * 1024 ? "This file is over 10 MB: choose a smaller one." : ""),
    link: () => (/^https?:\/\/\S+$/i.test(value) ? "" : "Give the whole address, starting with https:// or http://."),
  }[kbNewSource()]();
  if (wrong) problems.push({ field, text: wrong, empty: !value });
  // What the agent refused stands until its field changes.
  if (refused && kbNewValue(refused.field) === refused.value && [nameField, field].includes(refused.field)
    && !problems.some((p) => p.field === refused.field)) {
    problems[refused.field === nameField ? "unshift" : "push"]({ field: refused.field, text: refused.text });
  }
  return problems;
}

/** Shows the problem `text` of New topic's field `field` in place of its hint, which comes back
 * as it is cleared (""): the field's description either way, and not live, as in fieldProblem. */
function showKbNewProblem(field, text) {
  const hint = $({
    "kb-new-name": "#kb-new-name-hint",
    "kb-new-text": "#kb-new-text-md-hint",
    "kb-new-file-choose": "#kb-new-file-hint",
    "kb-new-link": "#kb-new-link-hint",
  }[field.id]);
  const id = `${field.id}-problem`;
  let node = document.getElementById(id);
  if (!text && !node) return;
  const [was, now] = text ? [hint.id, id] : [id, hint.id];
  const said = (field.getAttribute("aria-describedby") ?? "").split(" ");
  field.setAttribute("aria-describedby", said.map((t) => (t === was ? now : t)).join(" "));
  hint.hidden = Boolean(text);
  if (!text) {
    node.remove();
    field.removeAttribute("aria-invalid");
    return;
  }
  if (!node) {
    node = el("p", { class: "field-problem small", id, "data-problem-for": field.id });
    hint.after(node);
  }
  node.textContent = text;
  field.setAttribute("aria-invalid", "true");
}

/** Moves the focus to `field` of New topic, in the middle of what the dialog shows. */
function goToKbNew(field) {
  // First the focus, which brings the text box back from its preview.
  field.focus();
  field.scrollIntoView?.({ block: "center" });
}

/** Draws New topic's problems `list` (kbNewProblems), each by its field, clearing the others;
 * with more than one, the sharing's own included, the footer says how many, politely, with a
 * link to each ("2 problems: Name, Who gets it"). */
function drawKbNewProblems(list) {
  const s = kbNew();
  for (const old of $("#kb-new-form").querySelectorAll("[data-problem-for]")) {
    const field = document.getElementById(old.dataset.problemFor);
    if (!list.some((p) => p.field === field)) showKbNewProblem(field, "");
  }
  for (const { field, text } of list) showKbNewProblem(field, text);
  const places = list.map(({ field }) => ({ name: fieldLabelText(field), field: () => field }));
  if (!s.saved && $("#kb-new-sharing-error").textContent) places.push({ name: "Who gets it", field: s.sharing.firstPick });
  const count = `${places.length} problems: `;
  const says = places.length > 1 ? count + places.map((p) => p.name).join(", ") : "";
  const footer = $("#kb-new-problems");
  // Said once, not at every key.
  if (footer.textContent === says) return;
  const links = places.map(({ name, field }) => el("a", {
    href: `#${field().id || "kb-new-sharing"}`,
    onclick: (e) => {
      e.preventDefault();
      goToKbNew(field());
    },
  }, name));
  footer.replaceChildren(...(says ? [count, ...links.flatMap((link, i) => (i ? [", ", link] : [link]))] : []));
}

/** Checks again the fields of New topic that show a problem, and `field`, just left, if given.
 * What is empty waits for Save. */
function checkKbNew(field = null) {
  const { asked } = kbNew();
  const shown = [...$("#kb-new-form").querySelectorAll("[data-problem-for]")].map((n) => n.dataset.problemFor);
  if (field) shown.push(field.id);
  drawKbNewProblems(kbNewProblems().filter((p) => shown.includes(p.field.id) && (asked || !p.empty)));
}

/** Checks New topic as Save is pressed, all of it at once: whether it can be sent. The focus
 * goes to the first problem. Once the topic is saved, only its sharing is left to check. */
function kbNewReady() {
  const s = kbNew();
  s.asked = true;
  const list = s.saved ? [] : kbNewProblems();
  const shared = s.sharing.check();
  drawKbNewProblems(list);
  if (list.length || !shared) goToKbNew(list[0]?.field ?? s.sharing.firstPick());
  return !list.length && shared;
}

/** Checks each field of New topic as it is left, unless the owner is on the way out: to Cancel,
 * or to the question whether to discard. A field left by pressing the mouse is checked once the
 * click is done, so that no message moves what is clicked. The sharing's fields are left
 * together, and what they miss waits for Save, as an empty field does. */
function watchKbNewLeaving() {
  const dialog = $("#kb-new-dialog");
  const sharing = $("#kb-new-sharing");
  let pressed = false;
  let left = null;
  const check = () => {
    const field = left;
    left = null;
    const at = document.activeElement;
    const leaving = at === $("#kb-new-cancel") || (at && at !== document.body && !dialog.contains(at));
    if (!field || at === field || leaving || !dialog.open || kbNew().saving || kbNew().saved) return;
    if (!sharing.contains(field)) {
      checkKbNew(field);
    } else if (kbNew().asked && !sharing.contains(at)) {
      kbNew().sharing.check();
      checkKbNew();
    }
  };
  dialog.addEventListener("mousedown", () => { pressed = true; }, { capture: true });
  dialog.addEventListener("mouseup", () => {
    pressed = false;
    setTimeout(check, 0);
  }, { capture: true });
  dialog.addEventListener("focusout", (e) => {
    if (![$("#kb-new-name"), kbNewSourceField()].includes(e.target) && !sharing.contains(e.target)) return;
    left = e.target;
    // Once the focus is where it goes.
    if (!pressed) setTimeout(check, 0);
  }, { capture: true });
}

/** Makes the New topic dialog's text box and sharing fields, once, and wires it up. */
function setUpKbNew() {
  const s = kbNew();
  const form = $("#kb-new-form");
  s.editor = topicEditor("kb-new-text", () => $("#kb-new-name").value.trim(), kbNewWhole);
  $("#kb-new-write").replaceChildren(s.editor.node);
  s.sharing = sharingFields("topic", "kb-new-sharing");
  s.sharingNote = el("p", { class: "muted small", id: "kb-new-sharing-note", role: "status" });
  $("#kb-new-sharing").replaceChildren(s.sharingNote, ...s.sharing.nodes);
  $("#kb-new-sharing").addEventListener("change", () => { s.shared = true; });
  $("#kb-new-from").addEventListener("change", showKbNewSource);
  setUpKbNewFile();
  $("#kb-new-name").addEventListener("input", () => {
    showKbNewSharing();
    s.editor.size();
  });
  for (const type of ["input", "change"]) form.addEventListener(type, () => checkKbNew());
  watchKbNewLeaving();
  form.addEventListener("submit", submitKbNew);
  form.hasUnsavedChanges = () => {
    if (s.saving) return false;
    if (s.saved) return Boolean(s.saved.sharingFailed);
    return s.shared || [$("#kb-new-name"), s.editor.input, $("#kb-new-file-choose"), $("#kb-new-link")].some((f) => Boolean(kbNewValue(f)));
  };
  $("#kb-new-cancel").addEventListener("click", () => $("#kb-new-dialog").close());
  $("#kb-new-another").addEventListener("click", () => {
    emptyKbNew();
    $("#kb-new-name").focus();
  });
  $("#kb-new-open").addEventListener("click", () => {
    const { name } = s.saved;
    $("#kb-new-dialog").close();
    return openTopic(name);
  });
  $("#kb-new-dialog").addEventListener("close", () => $("#kb-new-btn").focus({ preventScroll: true }));
}

/** Shows the whole New topic form (`stage` "form"), only its Sharing, for a topic saved without
 * it ("sharing"), or only what was done, with Open topic and New topic ("done"). */
function showKbNewStage(stage) {
  $("#kb-new-fields").hidden = stage !== "form";
  $("#kb-new-sharing").hidden = stage === "done";
  $("#kb-new-submit").hidden = stage === "done";
  $("#kb-new-another").hidden = stage !== "done";
  $("#kb-new-open").hidden = stage !== "done";
  $("#kb-new-submit").textContent = stage === "sharing" ? "Save sharing" : "Save topic";
  $("#kb-new-cancel").textContent = stage === "form" ? "Cancel" : "Close";
  $("#kb-new-dialog").dataset.discard = stage === "sharing" ? "the sharing you picked" : "this topic";
}

/** Empties the New topic form, for another topic. */
function emptyKbNew() {
  const s = kbNew();
  $("#kb-new-form").reset();
  s.editor.input.value = "";
  Object.assign(s, { shared: false, like: undefined, refused: null, taken: null, asked: false, saved: null });
  for (const id of ["#kb-new-result", "#kb-new-error"]) $(id).textContent = "";
  showKbNewStage("form");
  showKbNewSource();
  showKbNewFile();
  showKbNewSharing();
  drawKbNewProblems([]);
}

/** Opens New topic: empty, unless it is still saving, or a save failed once it was closed and
 * kept what was typed. */
function openKbNew() {
  prepareDialog("#kb-new-dialog");
  const s = kbNew();
  if (!s.saving && !s.kept) emptyKbNew();
  s.kept = false;
  $("#kb-new-dialog").showModal();
  $("#kb-new-name").focus();
}

/** Sends the new topic `name`, from where the form says (`source`), over one that exists when
 * `replace`: resolves with the agent's answer, its size and sharing with it. */
function sendKbNew(name, source, value, replace) {
  const path = `/api/kb/${encodeURIComponent(name)}`;
  if (source === "write") return api(path, { method: "PUT", body: JSON.stringify({ text: value, replace }) });
  if (source === "link") return api(`${path}/from`, { method: "POST", body: JSON.stringify({ link: value, replace }) });
  const body = new FormData();
  body.append("file", value, value.name);
  if (replace) body.append("replace", "true");
  return api(`${path}/from`, { method: "POST", body });
}

/** The field a refusal of the new topic `name`, its text from `sourceField`, is about, as the
 * answer's `field` says, with its words; no field when it says none, or no answer came.
 * `taken`: a topic has the name, and it wasn't asked to replace it. */
function kbNewRefusal(err, name, sourceField) {
  const text = asSentence(String(err.message ?? err));
  const named = err.status ? err.body?.field : null;
  if (named === "replace") {
    return { field: $("#kb-new-name"), text: `There is a topic ${name} already. Save again to replace it, or choose another name.`, taken: true };
  }
  // A file or a link can't take a Microsoft 365 topic's place: only another name helps.
  const marked = ["origin", "labels"].includes(named) && sourceField !== kbNew().editor.input;
  if (named === "topic" || marked) return { field: $("#kb-new-name"), text, taken: false };
  return { field: named ? sourceField : null, text, taken: false };
}

/** Gives the topic just saved the sharing chosen (`choice`), if it has another one; what fails
 * is kept, to try again: the topic is saved all the same. */
async function saveKbNewSharing(choice) {
  const { sharing, saved } = kbNew();
  saved.sharingFailed = "";
  const body = sharing.changes(saved.sharing ?? {}, choice);
  if (!Object.keys(body).length) return;
  try {
    saved.sharing = await putSharing("topic", saved.name, body);
  } catch (err) {
    const now = saved.sharing ? `: it is ${sharingSummary(saved.sharing)} now` : "";
    saved.sharingFailed = `Topic ${saved.name} was saved, but its sharing wasn't${now}. ${asSentence(err.message)}`;
  }
}

/** Shows what New topic saved: the topic's size and sharing as the agent answered them; or, when
 * only its sharing failed, that, with Sharing to save again. Closed meanwhile, a toast says it. */
function showKbNewSaved() {
  const s = kbNew();
  const { name, chars, contextChars, sharing, sharingFailed } = s.saved;
  const open = $("#kb-new-dialog").open;
  if (sharingFailed) {
    showKbNewStage("sharing");
    if (open) s.sharing.say(sharingFailed);
    else toast(`${sharingFailed} Open the topic to change its sharing.`, "error");
    return;
  }
  const long = topicTooLong(contextChars);
  const does = `${knowledgeChars(chars)}, ${sharingSummary(sharing)}.`;
  const used = !long && sharing && sharing.scope !== "private";
  if (!open) {
    toast(`Saved topic ${name}: ${does}${long ? ` ${long}` : ""}`);
    return;
  }
  showKbNewStage("done");
  $("#kb-new-result").replaceChildren(el("strong", { text: `Saved ${name}` }), `: ${does}`,
    ...(used ? [" Plan steps use it with ", el("span", { class: "mono", text: `context=${name}` }), "."] : []),
    long ? ` ${long}` : "");
}

/** Saves the new topic, asking first when it replaces one, then its sharing; or, once the topic
 * is saved, only the sharing that failed. A refusal shows by its field and keeps what was
 * typed. */
async function submitKbNew(e) {
  e.preventDefault();
  const s = kbNew();
  const form = $("#kb-new-form");
  const dialog = $("#kb-new-dialog");
  const button = $("#kb-new-submit");
  const error = $("#kb-new-error");
  if (s.saving || buttonBusy(button) || (s.saved && !s.saved.sharingFailed)) return;
  error.textContent = "";
  s.refused = null;
  // The list may have changed since the name was typed.
  if (!s.saved) showKbNewSharing();
  if (!kbNewReady()) return;
  const choice = s.sharing.chosen();
  const name = $("#kb-new-name").value.trim();
  const source = kbNewSource();
  const field = kbNewSourceField();
  const value = source === "write" ? field.value : kbNewValue(field);
  const existing = s.saved ? null : kbNewExisting(name);
  if (existing) {
    const has = existing.chars == null ? "" : ` It has ${knowledgeChars(existing.chars)} now, and is ${sharingSummary(existing.sharing)}.`;
    const ok = await confirmDialog({
      title: `Replace the topic ${name}?`,
      body: `A topic ${name} exists already.${has} Its text is lost: this one takes its place, for every plan step that names it.`,
      confirm: "Replace topic",
      danger: true,
      irreversible: true,
    });
    if (!ok || !dialog.open) return;
  }
  const restore = markBusy(button, "Saving…");
  const release = holdFields(form, "input, select, textarea, #kb-new-drop button");
  s.saving = true;
  let refusal = null;
  try {
    if (!s.saved) {
      const res = await sendKbNew(name, source, value, Boolean(existing));
      s.saved = { name, chars: res.chars, contextChars: res.context_chars, sharing: res.sharing, sharingFailed: "" };
    }
    // A topic that is replaced keeps the sharing it has, unless the owner chose another.
    if (!existing || s.shared) await saveKbNewSharing(choice);
  } catch (err) {
    refusal = kbNewRefusal(err, name, field);
  }
  restore();
  release();
  s.saving = false;
  if (refusal) {
    if (refusal.taken) s.taken = name;
    const { text } = refusal;
    if (refusal.field) s.refused = { field: refusal.field, value: kbNewValue(refusal.field), text };
    else error.textContent = text;
    // Closed while it ran, the toast says it, and what was typed is there to open again.
    s.kept = !dialog.open;
    if (s.kept) {
      toast(`Topic ${name} wasn't saved: ${text}`, "error");
      drawKbNewProblems(kbNewProblems());
    } else if (refusal.field) kbNewReady();
    else if (focusLost()) button.focus();
    if (!refusal.taken) return;
  } else {
    showKbNewSaved();
    if (dialog.open) (s.saved.sharingFailed ? s.sharing.picked() : $("#kb-new-cancel")).focus();
  }
  await loadOps({ settle: true }).catch((err) => toast(err.message, "error"));
}

/** The front matter of a topic's `text`, as the agent reads it (knowledge::front_matter), or null:
 * `head`, its lines, between what opens it (`open`) and closes it (`close`), and the `body`
 * after it. Joined in that order, they are the text again. */
function kbFrontMatter(text) {
  const open = /^---[\r\n]*/.exec(text)?.[0];
  const end = open ? text.indexOf("\n---", open.length) : -1;
  if (end < 0) return null;
  const close = /^\n---[ \t\r]*\n?/.exec(text.slice(end))[0];
  return { open, head: text.slice(open.length, end), close, body: text.slice(end + close.length) };
}

/** A guide's front matter lines `head` with its fields as they are `now` where they aren't as
 * they were (`was`): a field's line is written in its place, or after the guide's lines before
 * it, and goes when the field is emptied. Every other line stays as it is. */
function kbGuideHead(head, was, now) {
  const order = ["tsg", "monitor", "match", "fix", "verify", "status"];
  const keyOf = (line) => (line.includes(":") ? line.slice(0, line.indexOf(":")).trim() : "");
  const end = head.includes("\r") ? "\r" : "";
  let lines = head.split("\n");
  for (const key of order.slice(1)) {
    if (now[key] === was[key]) continue;
    const keys = lines.map(keyOf);
    // The agent reads a repeated line's last one.
    let at = keys.lastIndexOf(key);
    if (!now[key]) at = -1;
    else if (at >= 0) lines[at] = `${key}: ${now[key]}${end}`;
    else {
      at = 1 + Math.max(...order.slice(0, order.indexOf(key)).map((k) => keys.lastIndexOf(k)));
      lines.splice(at, 0, `${key}: ${now[key]}${end}`);
    }
    lines = lines.filter((line, i) => i === at || keyOf(line) !== key);
  }
  return lines.join("\n");
}

/** What the page says of a topic another feature writes (`res`: what GET /api/kb/{topic}
 * answered), or null: `text`, and whether it is changed with its `own` editor, not Edit. */
function topicWriter(res) {
  if (res.lessons || res.written_by === "plan-lessons") {
    return { own: true, text: "Planning lessons have their own editor in place of Edit: Add lesson, and each lesson's buttons." };
  }
  if (res.decisions || res.written_by === "owner-decisions") {
    return { own: true, text: "Your decisions have their own editor in place of Edit: Edit decision and Delete decision, beside each one." };
  }
  if (res.written_by === "standin-source") {
    return { own: false, text: "A stand-in source writes this topic: its next refresh replaces what you change here." };
  }
  if (res.written_by === "ops-summary") {
    return { own: false, text: "proofkin kb learn writes this topic: the next one replaces what you change here." };
  }
  return null;
}

/** The sensitivity labels of Microsoft 365 topic `topic` (`res`: what GET /api/kb/{topic}
 * answered), or null for a topic from elsewhere. */
function topicM365Labels(topic, res) {
  if (res.origin && Array.isArray(res.labels)) return res.labels;
  return (state.knowledge ?? []).find((k) => k.name === topic)?.workiq ?? null;
}

/** The Edit topic dialog's state: its text box (`editor`, made with the dialog), the `topic` it
 * edits and what the agent answered of it (`res`, with its version), the front matter kept out
 * of the box (`front`, kbFrontMatter, or null), whether it is a `guide`, what its fields held as
 * it opened (`was`), the refusal that shows until its field changes, and whether a request
 * runs (`busy`). */
function kbEdit() {
  kbEdit.state ??= { topic: "", res: {}, front: null, guide: false, was: {}, refused: null, busy: false };
  return kbEdit.state;
}

/** A guide's fields in the Edit topic dialog, by their front matter's names. */
function kbEditFields() {
  return Object.fromEntries(["monitor", "match", "fix", "verify", "status"].map((key) => [key, $(`#kb-edit-${key}`)]));
}

/** What the Edit topic dialog's fields hold now. */
function kbEditValues() {
  const values = { text: kbEdit().editor.input.value };
  for (const [key, field] of Object.entries(kbEditFields())) values[key] = field.value.trim();
  return values;
}

function kbEditChanged() {
  const { was } = kbEdit();
  return Object.entries(kbEditValues()).some(([key, value]) => value !== was[key]);
}

/** The whole topic as Edit saves it, with `text` in its box: its front matter first, a guide's
 * fields written in it and a Microsoft 365 topic's mark as it was. */
function kbEditWhole(text) {
  const { res, front, guide, was } = kbEdit();
  // A text box makes every line's end its own: untouched, the text goes back as it came.
  const kept = text === was.text;
  if (!front) return kept ? res.text ?? text : text;
  const head = guide ? kbGuideHead(front.head, was, kbEditValues()) : front.head;
  const line = kept || front.close.endsWith("\n") ? "" : "\n";
  return `${front.open}${head}${front.close}${line}${kept ? front.body : text}`;
}

/** Fills select `field` with `options` ([value, words]) and picks `value`, which stays an
 * option, as it is, when it isn't one of them any more (`gone` says so). */
function fillKbEditSelect(field, options, value, gone) {
  const known = options.some(([v]) => v === value);
  const all = known ? options : [[value, value ? `${value} (${gone})` : "Pick one"], ...options];
  field.replaceChildren(...all.map(([v, words]) => el("option", { value: v, text: words })));
  field.value = value;
}

/** The checks a guide for `monitor` may name, as the agent allows them: those of the folder its
 * monitor runs in, or of every folder for any monitor, or one that isn't set up. */
function kbEditChecks(monitor) {
  const { res } = kbEdit();
  if (monitor === (res.tsg?.monitor ?? "")) return res.checks ?? [];
  const share = (state.ops?.monitors ?? []).find((m) => m.name === monitor)?.share;
  const folders = (state.ops?.checks ?? []).filter((f) => !share || f.folder === share);
  return [...new Set(folders.flatMap((f) => Object.keys(f.checks)))].sort();
}

/** Offers in Fix and Verify the checks the guide's monitor allows, with `fix` and `verify`
 * picked. */
function fillKbEditChecks(fix, verify) {
  const fields = kbEditFields();
  const checks = kbEditChecks(fields.monitor.value.trim()).map((name) => [name, name]);
  fillKbEditSelect(fields.fix, checks, fix, "not a check now");
  fillKbEditSelect(fields.verify, [["", "The monitor's own check"], ...checks], verify, "not a check now");
}

/** Shows topic `topic` in the Edit topic dialog as the agent answered it (`res`). */
function fillKbEdit(topic, res) {
  const s = kbEdit();
  const labels = topicM365Labels(topic, res);
  const front = res.tsg || labels ? kbFrontMatter(res.text) : null;
  const guide = Boolean(res.tsg && front);
  Object.assign(s, { topic, res, front, guide, refused: null });
  $("#kb-edit-h").textContent = `Edit topic ${topic}`;
  const writer = topicWriter(res);
  $("#kb-edit-writer").hidden = !writer;
  $("#kb-edit-writer").textContent = writer?.text ?? "";
  $("#kb-edit-origin").hidden = !labels;
  $("#kb-edit-origin").replaceChildren(...(labels ? [
    el("strong", { text: knowledgeOrigin(labels).text }),
    ". Where it came from and its labels decide which peers it may go to: they can't be changed here, and saving keeps them.",
  ] : []));
  $("#kb-edit-guide").hidden = !guide;
  const { monitor, match, status } = kbEditFields();
  const tsg = guide ? res.tsg : {};
  monitor.value = tsg.monitor ?? "";
  match.value = tsg.match ?? "";
  fillKbEditChecks(tsg.fix ?? "", tsg.verify ?? "");
  fillKbEditSelect(status, [["active", "Active"], ["draft", "Draft"]], tsg.status || "active", "not a status");
  s.editor.input.value = front ? front.body : res.text;
  s.was = kbEditValues();
  s.editor.size();
  drawFormProblems($("#kb-edit-form"), []);
  $("#kb-edit-error").textContent = guide && res.checks_error
    ? `The folders' checks can't be read, so Fix and Verify can't offer them: ${res.checks_error}` : "";
  $("#kb-edit-reload").hidden = true;
}

/** Puts the focus on the Edit topic dialog's first field, its text from the top. */
function focusKbEdit() {
  const { editor, guide } = kbEdit();
  // Focusing the box puts it back from its preview, for a guide too.
  editor.input.focus();
  // Only now that it shows can the lines its text wraps to be measured.
  editor.size();
  editor.input.setSelectionRange(0, 0);
  editor.input.scrollTop = 0;
  if (guide) $("#kb-edit-monitor").focus();
}

/** Opens Edit on topic `topic`, which the run dialog shows as `res`. */
function openKbEdit(topic, res) {
  prepareDialog("#kb-edit-dialog");
  fillKbEdit(topic, res);
  $("#kb-edit-dialog").showModal();
  focusKbEdit();
}

/** What is missing or wrong in the Edit topic form now (formReady), in its fields' order. */
function kbEditProblems() {
  const { editor, guide, was, refused } = kbEdit();
  const problems = [];
  const fix = $("#kb-edit-fix");
  if (guide && !fix.value) problems.push({ field: fix, text: "Pick the check that fixes it." });
  if (!editor.input.value.trim() && was.text.trim()) problems.push({ field: editor.input, text: "Write the topic's text." });
  // What the agent refused stands until its field changes.
  if (refused && refused.field.value === refused.value && !problems.some((p) => p.field === refused.field)) problems.push(refused);
  const order = [...Object.values(kbEditFields()), editor.input];
  return problems.sort((a, b) => order.indexOf(a.field) - order.indexOf(b.field));
}

/** What a refusal of the edit is about, as the answer's `field` says, with its words: `stale`,
 * the topic changed since it was opened (one deleted since can't be reloaded); or a field of
 * the form, none when it says none. */
function kbEditRefusal(err) {
  const { guide, editor } = kbEdit();
  const text = asSentence(String(err.message ?? err));
  const named = err.status ? err.body?.field : null;
  if (named === "version") return { stale: /\bchanged since\b/.test(text), field: null, text };
  if (named === "text") return { field: editor.input, text };
  const field = kbEditFields()[named] ?? null;
  // A guide's lines typed in the box itself have no fields of their own.
  return { field: field && !guide ? editor.input : field, text };
}

/** Marks the Edit topic dialog busy with `button`'s request, which says `label`: it stays open
 * until the request ends, so that what was typed is there if it fails. Returns what ends it. */
function kbEditBusy(button, label) {
  const s = kbEdit();
  const dialog = $("#kb-edit-dialog");
  const restore = markBusy(button, label);
  const release = holdButtons(["#kb-edit-cancel", "#kb-edit-reload", "#kb-edit-submit"].map((id) => $(id)).filter((b) => b !== button));
  const releaseFields = holdFields($("#kb-edit-form"));
  s.busy = true;
  dialog.askToClose = async () => false;
  return () => {
    restore();
    release();
    releaseFields();
    s.busy = false;
    delete dialog.askToClose;
  };
}

/** Saves the topic as edited, with the version it was opened at. A refusal shows by its field,
 * or, for a topic changed meanwhile, with Reload topic; either keeps what was typed. */
async function submitKbEdit(e) {
  e.preventDefault();
  const s = kbEdit();
  const form = $("#kb-edit-form");
  const button = $("#kb-edit-submit");
  const reload = $("#kb-edit-reload");
  const error = $("#kb-edit-error");
  if (s.busy) return;
  error.textContent = "";
  s.refused = null;
  if (!formReady(form, kbEditProblems)) return;
  const { topic, res } = s;
  const done = kbEditBusy(button, "Saving…");
  let saved;
  try {
    saved = await api(`/api/kb/${encodeURIComponent(topic)}`, {
      method: "PUT", body: JSON.stringify({ text: kbEditWhole(s.editor.input.value), version: res.version }),
    });
  } catch (err) {
    done();
    const { stale, field, text } = kbEditRefusal(err);
    if (field) {
      s.refused = { field, value: field.value, text };
      formReady(form, kbEditProblems);
      return;
    }
    error.textContent = text;
    if (stale) {
      reload.hidden = false;
      reload.focus();
    } else if (focusLost()) button.focus();
    return;
  }
  done();
  $("#kb-edit-dialog").close();
  const long = topicTooLong(saved.context_chars);
  toast(`Saved topic ${topic}: ${knowledgeChars(saved.chars)}.${long ? ` ${long}` : ""}`);
  await showTopicAgain(topic);
  await loadOps({ settle: true }).catch((err) => toast(err.message, "error"));
}

/** Reads the topic again in the Edit topic dialog, asking first when that loses what was typed. */
async function reloadKbEdit() {
  const s = kbEdit();
  const { topic } = s;
  if (s.busy) return;
  if (kbEditChanged() && !(await confirmDialog({
    title: `Reload the topic ${topic}?`,
    body: "Its text as it is now takes the place of what you typed here, which is lost. To keep some of it, copy it first.",
    confirm: "Reload topic",
    cancel: "Keep editing",
    danger: true,
    irreversible: true,
  }))) return;
  if (s.busy || !$("#kb-edit-dialog").open) return;
  const done = kbEditBusy($("#kb-edit-reload"), "Reloading…");
  let res;
  try {
    res = await api(`/api/kb/${encodeURIComponent(topic)}`);
  } catch (err) {
    done();
    $("#kb-edit-error").textContent = asSentence(err.message);
    return;
  }
  done();
  fillKbEdit(topic, res);
  focusKbEdit();
  if (shownTopic === topic) showTopic(topic, res);
}

/** Shows topic `topic`, just saved, again in the run dialog under Edit, as the agent keeps it. */
async function showTopicAgain(topic) {
  const dialog = $("#run-dialog");
  const shows = () => dialog.open && shownTopic === topic;
  let res;
  try {
    res = await api(`/api/kb/${encodeURIComponent(topic)}`);
  } catch (err) {
    // What it shows is the text from before.
    if (shows()) dialog.close();
    toast(err.message, "error");
    return;
  }
  if (!shows()) return;
  const back = document.activeElement === $("#run-edit-topic") || focusLost();
  showTopic(topic, res);
  if (back) $("#run-edit-topic").focus({ preventScroll: true });
}

/** Makes the Edit topic dialog's text box, once, and wires the dialog up. */
function setUpKbEdit() {
  const s = kbEdit();
  const form = $("#kb-edit-form");
  s.editor = topicEditor("kb-edit-text", () => s.topic, (text) => (s.editor ? kbEditWhole(text) : text));
  $("#kb-edit-write").replaceChildren(s.editor.node);
  s.was = kbEditValues();
  $("#kb-edit-monitor").addEventListener("input", () => fillKbEditChecks($("#kb-edit-fix").value, $("#kb-edit-verify").value));
  for (const type of ["input", "change"]) $("#kb-edit-guide").addEventListener(type, () => s.editor.size());
  form.addEventListener("submit", submitKbEdit);
  form.hasUnsavedChanges = kbEditChanged;
  $("#kb-edit-reload").addEventListener("click", reloadKbEdit);
  $("#kb-edit-cancel").addEventListener("click", () => $("#kb-edit-dialog").close());
  $("#kb-edit-dialog").addEventListener("close", () => $("#run-edit-topic")?.focus({ preventScroll: true }));
}

/** The Knowledge list's filter: the `words` typed, the `names` of the topics that have them all
 * (null while none were asked for, or when asking failed, with its `error`), and `asked`, which
 * tells the newest search's answer from an older one's. */
function kbFilter() {
  kbFilter.state ??= { words: "", names: null, answered: "", error: "", asked: 0, timer: null };
  return kbFilter.state;
}

/** The topics of `topics` that the filter shows: all of them without words. */
function kbFiltered(topics) {
  const { words, names } = kbFilter();
  return words && names ? topics.filter((k) => names.has(k.name)) : topics;
}

/** Says beside the filter how many of `topics` it found (`found`), or why it couldn't. */
function showKbFilter(topics, found) {
  const box = $("#kb-filter-box");
  if (!box) return;
  const { words, names, answered, error } = kbFilter();
  box.hidden = !topics.length && !words;
  const said = !words || !names ? ""
    : found.length ? `${found.length} of ${nOf(topics.length, "topic")} ${found.length === 1 ? "has" : "have"} all the words "${answered}".`
      : `No topic has all the words "${answered}".`;
  // A live line and an alert: written only when they change, so a refresh doesn't repeat them.
  if ($("#kb-filter-status").textContent !== said) $("#kb-filter-status").textContent = said;
  if ($("#kb-filter-error").textContent !== error) $("#kb-filter-error").textContent = error;
  $("#kb-filter-again").hidden = !error;
}

/** Asks the agent which topics have all the filter's words, in their name or text. Only the
 * newest search's answer counts: one that comes after a newer search is dropped. */
async function askKbFilter() {
  const s = kbFilter();
  const { words } = s;
  const asked = ++s.asked;
  let names = null;
  let error = "";
  try {
    const res = await api(`/api/kb?q=${encodeURIComponent(words)}`);
    names = new Set(res.knowledge.map((k) => k.name));
  } catch (err) {
    error = `The filter didn't work, so every topic shows: ${err.message}`;
  }
  if (asked !== s.asked) return;
  Object.assign(s, { names, error, answered: words });
  renderKnowledge();
}

/** Filters as the owner types, once they pause; without words, every topic shows at once. */
function onKbFilter() {
  const s = kbFilter();
  s.words = $("#kb-filter").value.trim();
  clearTimeout(s.timer);
  // An answer still on its way is for other words.
  s.asked++;
  if (s.words) {
    s.timer = setTimeout(askKbFilter, 250);
    return;
  }
  Object.assign(s, { names: null, answered: "", error: "" });
  renderKnowledge();
}

/** Wires up the Knowledge panel's New topic and its list's filter. */
function initKbNew() {
  onDialogReady("#kb-new-dialog", setUpKbNew);
  $("#kb-new-btn").addEventListener("click", openKbNew);
  $("#kb-filter").addEventListener("input", onKbFilter);
  $("#kb-filter-retry").addEventListener("click", async () => {
    const button = $("#kb-filter-retry");
    if (buttonBusy(button)) return;
    const restore = markBusy(button, "Filtering…");
    await askKbFilter();
    restore();
    // Its button is gone once the filter works.
    if ($("#kb-filter-again").hidden) $("#kb-filter").focus();
  });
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
    showTopic(topic, await api(`/api/kb/${encodeURIComponent(topic)}`));
    $("#run-dialog").showModal();
    $("#run-close").focus();
  } catch (err) {
    toast(err.message, "error");
  }
}

/** Fills the run dialog with knowledge topic `topic` as GET /api/kb/{topic} answered it (`res`):
 * its text, or its own editor, its Sharing, and Edit and Delete topic where they apply. */
function showTopic(topic, res) {
  runDialogFor(`Knowledge: ${topic}`);
  const report = $("#run-report");
  if (res.lessons) showPlanLessons(report, res.lessons);
  else if (res.decisions) showOwnerDecisions(report, res.decisions);
  else report.replaceChildren(markdownShown.topic(res.text));
  const writer = topicWriter(res);
  if (writer) report.prepend(el("p", { class: writer.own ? "muted small" : "note", id: "run-topic-writer", text: writer.text }));
  shownTopic = topic;
  showSharing("topic", topic, res);
  if (!writer?.own) {
    const edit = $("#run-edit-topic");
    edit.setAttribute("aria-label", `Edit topic ${topic}`);
    edit.onclick = () => openKbEdit(topic, res);
    edit.hidden = false;
  }
  // The owner's decisions are deleted one at a time: the agent refuses deleting them whole.
  if (!res.decisions) {
    const remove = $("#run-delete-topic");
    remove.hidden = false;
    remove.onclick = () => deleteTopic(topic, res, remove);
  }
}

// The knowledge topic the run dialog shows, which its Delete topic deletes (null: none).
let shownTopic = null;

/** Hides Delete topic, its error, a topic's or skill's Edit and the Sharing box: the run dialog
 * shows no knowledge topic (or skill) now. */
function hideTopicDelete() {
  shownTopic = null;
  const remove = $("#run-delete-topic");
  remove.hidden = true;
  remove.restoreBusy?.();
  remove.restoreBusy = null;
  remove.textContent = "Delete topic";
  remove.onclick = null;
  for (const id of ["#run-edit-skill", "#run-edit-topic"]) {
    $(id).hidden = true;
    $(id).onclick = null;
  }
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

