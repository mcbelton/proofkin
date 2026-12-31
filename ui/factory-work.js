// Proofkin web UI: the work a Factory release did (#3049), under the agent's Releases. For a
// release and a time window: its production tasks apart from retries, evaluations, canaries
// and drift watches; how they ended (Timed out and Lost contact apart from Failed); their
// kinds, checks and times; where people stepped in; and the time it saved, each with the
// baseline it is measured against. What its records can't tell reads "unknown", and each
// count opens the records it counts. The owner sets the baselines here: a duration, or the
// median of comparable work done without the agent. Uses app.js helpers ($, el, api, toast,
// stamp, markBusy, buttonBusy, confirmDialog, openRun, openPlanGraph) and factory.js's.
"use strict";

const FACTORY_WORK_WINDOWS = [["1", "Last 24 hours"], ["7", "Last 7 days"], ["30", "Last 30 days"], ["90", "Last 90 days"], ["custom", "Between two dates"]];
const FACTORY_WORK_OUTCOMES = [["passed", "Passed"], ["failed", "Failed"], ["timed_out", "Timed out"], ["lost_contact", "Lost contact"],
  ["needs_you", "Needs you"], ["cancelling", "Cancelling"], ["paused", "Paused"], ["running", "Running"], ["waiting", "Waiting"],
  ["cancelled", "Cancelled"], ["skipped", "Skipped"]];
// How a task ended that is always shown, even at 0: a timeout or a lost machine is never a failure.
const FACTORY_WORK_ALWAYS = new Set(["passed", "failed", "timed_out", "lost_contact"]);
const FACTORY_WORK_CHECKS = [["passed", "Passed"], ["failed", "Failed"], ["fails_anyway", "Failed without the change too"],
  ["timed_out", "Timed out"], ["stopped", "Its machine couldn't finish"]];
const FACTORY_WORK_PEOPLE = [["sign_offs", "Sign-offs a person answered"], ["changes_asked", "Rounds of changes they asked for"],
  ["manual_retries", "Steps a person ran again"], ["cancellations", "Steps a person cancelled"], ["pauses", "Tasks a person paused"],
  ["takeovers", "Tasks a person moved to another member"]];
const FACTORY_WORK_EVALS = [["evaluation", "Evaluations"], ["canary", "Canaries"], ["drift", "Drift watches"]];
const FACTORY_WORK_GAPS = { runs_dir: "The runs folder", run: "Run", resumed: "The run resumed by", ledger: "The ledger of run",
  plan_text: "The plan text of run", evaluations: "The evaluations of", release: "Release", baselines: "The baselines of" };
// How many of a count's records are listed at once.
const FACTORY_WORK_REFS = 50;

/// What its tasks said they used, "unknown" for what none of them said.
function factoryWorkUsage(u) {
  const parts = [];
  const tokens = (n) => (n == null ? "unknown" : n.toLocaleString());
  if (u?.input_tokens != null || u?.output_tokens != null) parts.push(`${tokens(u.input_tokens)} in, ${tokens(u.output_tokens)} out tokens`);
  if (u?.premium_requests != null) parts.push(`${u.premium_requests.toFixed(1)} premium requests`);
  if (u?.cost_usd != null) parts.push(`$${u.cost_usd.toFixed(2)}`);
  return parts.join("; ") || "unknown";
}

/// A duration in words: "45s", "12 min" or "2 h 5 min".
function factoryDuration(ms) {
  const secs = Math.round(Math.abs(ms) / 1000);
  if (secs < 60) return `${secs}s`;
  const mins = Math.round(secs / 60);
  if (mins < 60) return `${mins} min`;
  return `${Math.floor(mins / 60)} h${mins % 60 ? ` ${mins % 60} min` : ""}`;
}

/// The Work it did section of agent `agent`'s Releases: kept while the dialog shows the
/// agent, so its choices and what was typed stay when Releases is drawn again.
function factoryWorkSection(agent) {
  const released = (agent.releases ?? []).filter((r) => r.state === "released");
  let w = factoryState.work;
  if (!w || w.agent !== agent.name) {
    w = factoryState.work = { agent: agent.name, version: null, window: "7", from: "", to: "", node: null, loaded: null };
  }
  if (!released.length) {
    w.node = null;
    w.version = null;
    return el("section", { class: "factory-work", "aria-labelledby": "factory-work-h" },
      el("h3", { id: "factory-work-h", text: "Work it did" }),
      el("p", { class: "muted small", text: "Once it has a release, the work it does as that release is counted here: its tasks, how they ended, where people stepped in and the time it saved." }));
  }
  if (!released.some((r) => r.version === w.version)) {
    w.version = (released.find((r) => r.version === agent.active_version) ?? released[0]).version;
  }
  w.node ??= factoryWorkNode(w);
  const pick = w.node.querySelector("#factory-work-version");
  pick.replaceChildren(...released.map((r) => el("option", {
    value: r.version, text: r.version === agent.active_version ? `${r.version} (active)` : r.version,
  })));
  pick.value = w.version;
  return w.node;
}

function factoryWorkNode(w) {
  const version = el("select", {});
  const range = el("select", {}, ...FACTORY_WORK_WINDOWS.map(([v, label]) => el("option", { value: v, text: label })));
  range.value = w.window;
  const from = el("input", { type: "date", value: w.from || undefined });
  const to = el("input", { type: "date", value: w.to || undefined });
  const custom = el("div", { class: "factory-grid", id: "factory-work-custom", hidden: w.window !== "custom" },
    factoryField("factory-work-from", "From", from, "Its first day."),
    factoryField("factory-work-to", "To", to, "Its last day, included."));
  version.addEventListener("change", () => {
    w.version = version.value;
    return loadFactoryWork();
  });
  range.addEventListener("change", () => {
    w.window = range.value;
    custom.hidden = w.window !== "custom";
    return loadFactoryWork();
  });
  for (const [input, key] of [[from, "from"], [to, "to"]]) {
    input.addEventListener("change", () => {
      w[key] = input.value;
      return loadFactoryWork();
    });
  }
  return el("section", { class: "factory-work", "aria-labelledby": "factory-work-h" },
    el("h3", { id: "factory-work-h", text: "Work it did" }),
    el("p", { class: "muted small", text: "Its tasks in your plans by release, from your runs: production work, apart from retries, evaluations, canaries and drift watches. What the records can't tell reads unknown. Choose a count to see the records it counts." }),
    el("div", { class: "factory-grid" },
      factoryField("factory-work-version", "Release", version),
      factoryField("factory-work-window", "Time", range)),
    custom,
    el("p", { class: "form-error", role: "alert", id: "factory-work-range-error" }),
    el("div", { id: "factory-work-body" }));
}

/// The window chosen, as the API's query: `{ query }`, or `{ error }` when its dates can't be one.
/// The last day ends at the next local midnight, which isn't always 24 hours on.
function factoryWorkWindow(w) {
  if (w.window !== "custom") return { query: `?since=${w.window}d` };
  if (!w.from || !w.to) return { error: "Choose the first and the last day." };
  const start = Date.parse(`${w.from}T00:00:00`);
  const [y, m, d] = w.to.split("-").map(Number);
  const end = Number.isNaN(Date.parse(`${w.to}T00:00:00`)) ? NaN : new Date(y, m - 1, d + 1).getTime();
  if (Number.isNaN(start) || Number.isNaN(end)) return { error: "A day is a date, like 2026-03-02." };
  if (start >= end) return { error: "The first day comes after the last." };
  return { query: `?from=${encodeURIComponent(new Date(start).toISOString())}&to=${encodeURIComponent(new Date(end).toISOString())}` };
}

/// Loads the work of the release and window chosen; unless `force`, only when they changed.
async function loadFactoryWork(force = true) {
  const w = factoryState.work;
  const body = $("#factory-work-body");
  if (!w?.version || !body || !w.node?.contains(body)) return;
  const rangeError = $("#factory-work-range-error");
  const chosen = factoryWorkWindow(w);
  rangeError.textContent = chosen.error ?? "";
  if (chosen.error) {
    w.loaded = null;
    body.replaceChildren();
    return;
  }
  const key = `${w.version}${chosen.query}`;
  if (!force && w.loaded === key) return;
  w.loaded = key;
  body.setAttribute("aria-busy", "true");
  if (!body.childNodes.length) body.replaceChildren(el("p", { class: "muted small", text: "Loading…" }));
  try {
    const data = await api(`/api/factory/agents/${encodeURIComponent(w.agent)}/releases/${encodeURIComponent(w.version)}/work${chosen.query}`);
    if (factoryState.work !== w || w.loaded !== key) return;
    w.data = data;
    body.replaceChildren(...factoryWorkView(w, data));
  } catch (err) {
    if (factoryState.work !== w || w.loaded !== key) return;
    w.loaded = null;
    body.replaceChildren(el("p", { class: "form-error", role: "alert", text: err.message }));
  } finally {
    body.removeAttribute("aria-busy");
  }
}

function factoryWorkView(w, m) {
  const evidence = el("section", { class: "factory-work-evidence", id: "factory-work-evidence", role: "region", "aria-labelledby": "factory-work-evidence-h", hidden: true },
    el("h4", { id: "factory-work-evidence-h", tabindex: "-1" }), el("div", {}));
  const count = (label, c) => factoryWorkCount(label, c, evidence);
  const rows = (pairs) => pairs.map(([label, cell]) => el("tr", {}, el("th", { scope: "row", text: label }), el("td", {}, cell)));
  const table = (caption, pairs) => el("div", { class: "factory-matrix-wrap", tabindex: "0", role: "region", "aria-label": caption },
    el("table", { class: "factory-matrix factory-work-table" }, el("tbody", {}, ...rows(pairs))));
  const purposes = m.purposes ?? {};
  const unknownTime = (ms) => (ms == null ? "unknown" : factoryDuration(ms));
  const durations = m.durations ?? {};
  const timesShown = (text) => (durations.refs?.length ? factoryWorkRefsButton(text, "Tasks whose times were recorded", durations.refs, evidence) : text);
  const work = [
    ["Tasks", count("Tasks", m.tasks)],
    ["First tries", count("First tries", purposes.production)],
    ["Run again by the boss", count("Run again by the boss", purposes.automatic_retry)],
    ["Run again by a person", count("Run again by a person", purposes.manual_retry)],
    ["Plans", count("Plans", m.plans)],
    ["Runs", count("Runs", m.runs)],
    ["Used by more than one plan", m.repeated_use == null ? "unknown" : m.repeated_use ? "Yes" : "No"],
    ["Time, in all", timesShown(unknownTime(durations.total_ms))],
    ["Time, the median task", timesShown(unknownTime(durations.median_ms))],
    ["Usage its tasks reported", factoryWorkUsage(m.usage?.recorded)],
    ["Tasks that reported usage", count("Tasks that reported usage", m.usage?.reported)],
    ["Tasks that didn't", count("Tasks that didn't report usage", m.usage?.unreported)],
  ];
  const outcomes = FACTORY_WORK_OUTCOMES.filter(([k]) => FACTORY_WORK_ALWAYS.has(k) || m.outcomes?.[k]?.value !== 0)
    .map(([k, label]) => [label, count(label, m.outcomes?.[k])]);
  const kinds = (m.kinds ?? []).map(([kind, c]) => {
    const label = kind.skill != null ? `Skill ${kind.skill}` : `Capability ${kind.capability}`;
    return [label, count(label, c)];
  });
  const checks = FACTORY_WORK_CHECKS.map(([k, label]) => [label, count(`Checks: ${label}`, m.checks?.[k])]);
  const people = FACTORY_WORK_PEOPLE.map(([k, label]) => [label, count(label, m.interventions?.[k])]);
  const evalHead = el("tr", {}, ...["", "Runs", "Passed", "Failed", "Not finished"].map((h, i) => el(i ? "th" : "td", i ? { scope: "col", text: h } : {})));
  const evalRows = FACTORY_WORK_EVALS.map(([k, label]) => {
    const e = m.evaluations?.[k] ?? {};
    return el("tr", {}, el("th", { scope: "row", text: label }),
      ...[["runs", "runs"], ["passed", "passed"], ["failed", "failed"], ["unfinished", "not finished"]]
        .map(([key, words]) => el("td", {}, count(`${label}: ${words}`, e[key]))));
  });
  return [
    factoryWorkActivity(m, evidence),
    el("h4", { text: "Production work" }), table("Production work", work),
    el("h4", { text: "How its tasks ended" }), table("How its tasks ended", outcomes),
    el("h4", { text: "Kinds of work" }),
    kinds.length ? table("Kinds of work", kinds) : el("p", { class: "muted small", text: m.tasks?.value === 0 ? "None: it had no task." : "Unknown." }),
    el("h4", { text: "Their checks" }), table("Their checks", checks),
    el("h4", { text: "Where people stepped in" }), table("Where people stepped in", people),
    el("h4", { text: "Evaluations, canaries and drift watches" }),
    el("p", { class: "muted small", text: "Runs that test the release, not its work: counted apart from its tasks." }),
    el("div", { class: "factory-matrix-wrap", tabindex: "0", role: "region", "aria-label": "Evaluations, canaries and drift watches" },
      el("table", { class: "factory-matrix" }, el("thead", {}, evalHead), el("tbody", {}, ...evalRows))),
    evidence,
    ...factoryTimeSaved(m, evidence),
    factoryBaselines(w, m),
    ...factoryWorkGaps(m),
  ];
}

/// Whether it was used in the window, in a line.
function factoryWorkActivity(m, evidence) {
  const release = `${m.release.agent}@${m.release.version}`;
  const line = el("p", { role: "status", id: "factory-work-activity" });
  if (m.activity === "used") {
    const n = m.tasks?.value;
    line.append(n == null
      ? `${release} had at least ${factoryPlural(m.tasks?.refs?.length ?? 0, "task", "tasks")} in this time; records that may hold more couldn't be read (below).`
      : `${release} had ${factoryPlural(n, "task", "tasks")} in this time.`);
  } else if (m.activity === "unused") {
    line.append(`${release} wasn't used in this time: no task in `,
      factoryWorkRefsButton(factoryPlural(m.scanned?.length ?? 0, "run", "runs"), "Runs looked at", m.scanned ?? [], evidence),
      " acted as it.");
  } else {
    line.append(`Unknown whether ${release} was used in this time: no task was found, but records that may hold some couldn't be read (below).`);
  }
  return line;
}

/// A count's cell: its value, which opens the records it counts; "unknown" when it can't be told.
function factoryWorkCount(label, c, evidence) {
  const refs = c?.refs ?? [];
  if (c?.value == null) {
    return refs.length ? factoryWorkRefsButton(`unknown (${refs.length} found)`, label, refs, evidence) : "unknown";
  }
  return refs.length ? factoryWorkRefsButton(String(c.value), label, refs, evidence) : String(c.value);
}

function factoryWorkRefsButton(text, label, refs, evidence) {
  return el("button", {
    type: "button", class: "btn link small", "aria-label": `${text}: show the ${label.toLowerCase()}`,
    onclick: () => factoryShowRefs(label, refs, evidence),
  }, text);
}

/// Shows the records `refs` behind count `label`, each opening what it names, a page at a time.
function factoryShowRefs(label, refs, evidence) {
  const [heading, list] = evidence.children;
  heading.textContent = `${label}: ${factoryPlural(refs.length, "record", "records")}`;
  const items = el("ul", { class: "factory-work-refs", role: "list" });
  const more = el("button", { type: "button", class: "btn link small" });
  const page = () => {
    const shown = items.children.length;
    const next = refs.slice(shown, shown + FACTORY_WORK_REFS).map((r) => el("li", {}, factoryRefButton(r)));
    items.append(...next);
    const left = refs.length - items.children.length;
    more.hidden = left <= 0;
    more.textContent = `Show ${Math.min(left, FACTORY_WORK_REFS)} more of ${left}`;
    return next[0];
  };
  more.addEventListener("click", () => page()?.querySelector("button")?.focus());
  page();
  list.replaceChildren(items, more);
  evidence.hidden = false;
  heading.focus();
}

/// A record a count counted, as a button that opens it.
function factoryRefButton(r) {
  const button = (text, open) => el("button", { type: "button", class: "btn link small", onclick: open }, text);
  switch (r.ref) {
    case "run": return button(`Run ${r.run}`, () => openRun(r.run));
    case "plan": return button(`Plan ${r.plan}`, (e) => openPlanGraph(r.plan, e.currentTarget));
    case "task": return button(`Step ${r.step} of run ${r.run}${r.task != null ? `, task ${r.task}` : ""}`, () => openRun(r.run));
    case "check": return button(`Check ${r.check} of step ${r.step}, run ${r.run}`, () => openRun(r.run));
    case "event": return button(`Step ${r.step} of run ${r.run}, at ${stamp(r.at_unix_ms)}`, () => openRun(r.run));
    case "eval_run": return button(`Case ${r.case}, repetition ${r.repetition} of evaluation ${r.evaluation}`, () => factoryOpenEvaluation(r.evaluation));
    default: return el("span", { class: "small", text: JSON.stringify(r) });
  }
}

/// Shows evaluation `id` under Evaluations.
async function factoryOpenEvaluation(id) {
  factoryState.report = { id };
  factoryState.reportPicked = true;
  selectFactoryTab("reports", true);
  await renderFactoryReports();
}

/// A baseline in words: how long, where it comes from, and who set it when.
function factoryBaselineText(b) {
  const from = b.source === "measured"
    ? `the median of ${factoryPlural(b.tasks?.length ?? 0, "task", "tasks")} done without the agent`
    : "entered";
  return `${factoryDuration(b.source === "measured" ? b.median_ms : b.duration_ms)} without the agent (${from}), set by ${b.by === "me" ? "you" : b.by} ${stamp(Date.parse(b.at))}`;
}

/// Whether the release's baselines couldn't be read: its time saved is then unknown.
function factoryBaselinesUnread(m) {
  return (m.gaps ?? []).some((g) => g.kind === "baselines");
}

/// The time its passed tasks saved, by the baseline each is measured against.
function factoryTimeSaved(m, evidence) {
  const saved = m.time_saved ?? { tasks: [] };
  const head = el("h4", { text: "Time saved" });
  const unread = factoryBaselinesUnread(m);
  const tasksUnknown = m.tasks?.value == null;
  if (!saved.tasks.length) {
    const text = tasksUnknown ? "Unknown: records that may hold its passed tasks couldn't be read (below)."
      : saved.total_ms != null ? "No task passed in this time, so it saved no time to count."
        : unread ? "Unknown: no task passed, and its baselines couldn't be read (below)."
          : "Unknown: no task passed, and the release has no baseline to measure against. Set one below.";
    return [head, el("p", { class: "muted small", id: "factory-work-saved-total", text })];
  }
  const groups = new Map();
  for (const t of saved.tasks) {
    const key = t.baseline ? `${t.baseline.scope}:${t.baseline.skill ?? ""}` : !unread && t.kind == null ? "kind" : "";
    if (!groups.has(key)) groups.set(key, { key, baseline: t.baseline, tasks: [] });
    groups.get(key).tasks.push(t);
  }
  const items = [...groups.values()].map(({ key, baseline, tasks }) => {
    const refs = tasks.map((t) => t.task);
    const n = factoryWorkRefsButton(factoryPlural(tasks.length, "task", "tasks"), "Passed tasks", refs, evidence);
    if (!baseline && unread) {
      return el("li", {}, n, " whose time saved is unknown: the release's baselines couldn't be read (below).");
    }
    if (!baseline && key === "kind") {
      return el("li", {}, n, " whose time saved is unknown: their skill isn't known, as their plan text couldn't be read (below).");
    }
    if (!baseline) {
      return el("li", {}, n, " with no baseline: their time saved is unknown. Set the release's baseline, or their skill's, below.");
    }
    const what = baseline.scope === "skill" ? `skill ${baseline.skill}'s baseline` : "the release's baseline";
    const known = tasks.filter((t) => t.saved_ms != null);
    const sum = known.reduce((a, t) => a + t.saved_ms, 0);
    const result = known.length < tasks.length
      ? `unknown: ${factoryPlural(tasks.length - known.length, "time wasn't", "times weren't")} recorded`
      : sum >= 0 ? `${factoryDuration(sum)} saved` : `${factoryDuration(sum)} more than without it`;
    return el("li", {}, n, ` against ${what}, ${factoryBaselineText(baseline.baseline)}: ${result}.`);
  });
  const total = saved.total_ms;
  const why = unread ? "its baselines couldn't be read"
    : tasksUnknown ? "records that may hold more of its tasks couldn't be read"
      : "a task above has no baseline or no recorded time";
  return [head,
    el("ul", { class: "factory-work-saved", role: "list" }, ...items),
    el("p", { class: "small", id: "factory-work-saved-total", text: total == null
      ? `In all: unknown, as ${why}.`
      : `In all: ${factoryDuration(total)} ${total >= 0 ? "saved" : "more than without it"}, against the baselines above.` })];
}

/// The release's baselines and the form that sets one.
function factoryBaselines(w, m) {
  const set = m.baselines ?? {};
  const version = m.release.version;
  const all = [...(set.baseline ? [[null, set.baseline]] : []), ...Object.entries(set.skills ?? {})];
  const listError = el("p", { class: "form-error", role: "alert", id: "factory-base-list-error" });
  const clear = async (skill, button) => {
    const ok = await confirmDialog({
      title: skill ? `Clear skill ${skill}'s baseline?` : "Clear the release's baseline?",
      body: `Time saved by ${skill ? `its ${skill} tasks` : "its tasks"} is then measured against ${skill ? "the release's baseline, if it has one" : "their skill's baseline, if it has one"}, else unknown.`,
      confirm: "Clear baseline",
      irreversible: true,
    });
    if (!ok || buttonBusy(button)) return;
    listError.textContent = "";
    const restore = markBusy(button, "Clearing…");
    try {
      await factoryApi(`/api/factory/agents/${encodeURIComponent(w.agent)}/releases/${encodeURIComponent(version)}/baselines${skill ? `?skill=${encodeURIComponent(skill)}` : ""}`, { method: "DELETE" });
    } catch (err) {
      listError.textContent = err.message;
      restore();
      button.focus();
      return;
    }
    restore();
    toast(skill ? `Cleared skill ${skill}'s baseline of ${version}` : `Cleared the baseline of ${version}`);
    await loadFactoryWork();
    $("#factory-base-h")?.focus();
  };
  return el("section", { class: "factory-work-baselines", "aria-labelledby": "factory-base-h" },
    el("h4", { id: "factory-base-h", tabindex: "-1", text: `Baselines of ${version}` }),
    el("p", { class: "muted small", text: "How long the work takes without the agent: time saved is measured against it, and never guessed. A skill's baseline counts for that skill's tasks; the release's, for the others." }),
    all.length
      ? el("ul", { class: "factory-work-saved", role: "list", id: "factory-base-list" }, ...all.map(([skill, b]) => el("li", {},
        el("strong", { text: skill ? `Skill ${skill}` : "The release" }), `: ${factoryBaselineText(b)} `,
        el("button", { type: "button", class: "btn small", "data-skill": skill ?? "", "aria-label": `Clear ${skill ? `skill ${skill}'s` : "the release's"} baseline`, onclick: (e) => clear(skill, e.currentTarget) }, "Clear"))))
      : el("p", { class: "small", id: "factory-base-list", text: m.baselines == null || factoryBaselinesUnread(m)
        ? "They couldn't be read (below): its time saved reads unknown."
        : "None set: its time saved reads unknown." }),
    listError,
    factoryBaselineForm(w, m));
}

function factoryBaselineForm(w, m) {
  const version = m.release.version;
  const skill = el("input", { type: "text", maxlength: "64", spellcheck: "false", autocomplete: "off" });
  const how = (value, label, checked) => el("label", { class: "check" },
    el("input", { type: "radio", name: "factory-base-how", value, checked }), ` ${label}`);
  const entered = how("entered", "A duration you enter", true);
  const measured = how("measured", "The median of work done without the agent", false);
  const minutes = el("input", { type: "number", min: "1", step: "1", inputmode: "numeric" });
  const minutesField = factoryField("factory-base-minutes", "Minutes without the agent", minutes, "How long one task like its tasks takes a person, or a plan without it.");
  const pickBox = el("div", { id: "factory-base-pick", hidden: true });
  const median = el("p", { class: "small", id: "factory-base-median", role: "status" });
  const error = el("p", { class: "form-error", role: "alert", id: "factory-base-error" });
  const save = el("button", { type: "submit", class: "btn primary", id: "factory-base-save" }, "Save baseline");
  const chosen = () => [...pickBox.querySelectorAll("input[type=checkbox]")].filter((c) => c.checked);
  const showMedian = () => {
    const ms = chosen().map((c) => Number(c.getAttribute("data-ms"))).sort((a, b) => a - b);
    const n = ms.length;
    median.textContent = n ? `The median of ${factoryPlural(n, "task", "tasks")} chosen: ${factoryDuration(n % 2 ? ms[(n - 1) / 2] : (ms[n / 2 - 1] + ms[n / 2]) / 2)}` : "";
  };
  const findComparable = async () => {
    const s = skill.value.trim();
    pickBox.replaceChildren(el("p", { class: "muted small", text: "Loading…" }));
    median.textContent = "";
    try {
      const found = await api(`/api/factory/agents/${encodeURIComponent(w.agent)}/comparable${s ? `?skill=${encodeURIComponent(s)}` : ""}`);
      const tasks = found.tasks ?? [];
      pickBox.replaceChildren(
        el("fieldset", { class: "factory-work-pick" },
          el("legend", { text: s ? `Finished steps of skill ${s}, done without the agent` : "Finished steps done without the agent" }),
          tasks.length
            ? el("ul", { class: "factory-work-refs", role: "list" }, ...tasks.map((t) => el("li", {},
              el("label", { class: "check" },
                el("input", { type: "checkbox", value: `${t.run}/${t.step}`, "data-run": t.run, "data-step": t.step, "data-ms": String(t.duration_ms), onchange: showMedian }),
                ` Step ${t.step} of run ${t.run}: ${factoryDuration(t.duration_ms)}, ended ${stamp(t.ended_unix_ms)}${t.skill ? ` · ${t.skill}` : ""}`),
              " ", el("button", { type: "button", class: "btn link small", "aria-label": `Open run ${t.run}`, onclick: () => openRun(t.run) }, "Open run"))))
            : el("p", { class: "muted small", text: s ? `No finished step of skill ${s} done without the agent has a recorded time.` : "No finished step done without the agent has a recorded time." }),
          found.omitted ? el("p", { class: "muted small", text: "The newest are listed: name a skill to narrow them." }) : null,
          found.gaps?.length ? el("p", { class: "muted small", text: `Runs that couldn't be read: ${found.gaps.map((g) => g.id ?? g.why).join(", ")}` }) : null),
        median);
    } catch (err) {
      pickBox.replaceChildren(el("p", { class: "form-error", role: "alert", text: err.message }));
    }
  };
  const showHow = () => {
    const isMeasured = measured.querySelector("input").checked;
    minutesField.hidden = isMeasured;
    pickBox.hidden = !isMeasured;
    if (isMeasured) return findComparable();
    return undefined;
  };
  for (const choice of [entered, measured]) choice.querySelector("input").addEventListener("change", showHow);
  skill.addEventListener("change", () => (measured.querySelector("input").checked ? findComparable() : undefined));
  const form = el("form", { class: "factory-inline", id: "factory-base-form", novalidate: true },
    el("h4", { text: "Set a baseline" }),
    factoryField("factory-base-skill", "Skill (optional)", skill, "Empty: the release's baseline. A skill's name: the baseline of its tasks of that skill."),
    el("fieldset", { class: "factory-work-how" }, el("legend", { text: "Baseline from" }), entered, measured),
    minutesField, pickBox, error,
    el("div", { class: "factory-actions" }, save));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    error.textContent = "";
    minutes.removeAttribute("aria-invalid");
    const s = skill.value.trim();
    const body = s ? { skill: s } : {};
    if (measured.querySelector("input").checked) {
      const picked = chosen();
      if (!picked.length) {
        error.textContent = "Choose at least one task done without the agent.";
        (pickBox.querySelector("input") ?? save).focus();
        return;
      }
      body.tasks = picked.map((c) => ({ run: c.getAttribute("data-run"), step: c.getAttribute("data-step") }));
    } else {
      const n = Number(minutes.value);
      if (!minutes.value.trim() || !Number.isFinite(n) || n <= 0) {
        error.textContent = "Enter how many minutes it takes without the agent, more than 0.";
        minutes.setAttribute("aria-invalid", "true");
        minutes.focus();
        return;
      }
      body.duration_ms = Math.round(n * 60000);
    }
    if (buttonBusy(save)) return;
    const restore = markBusy(save, "Saving…");
    try {
      await factoryApi(`/api/factory/agents/${encodeURIComponent(w.agent)}/releases/${encodeURIComponent(version)}/baselines`, { method: "PUT", body: JSON.stringify(body) });
    } catch (err) {
      error.textContent = err.message;
      restore();
      save.focus();
      return;
    }
    restore();
    toast(s ? `Set skill ${s}'s baseline of ${version}` : `Set the baseline of ${version}`);
    await loadFactoryWork();
    $("#factory-base-h")?.focus();
  });
  return form;
}

/// The records the counts needed that couldn't be read, and why.
function factoryWorkGaps(m) {
  if (!m.gaps?.length) return [];
  return [el("h4", { text: "Records that couldn't be read" }),
    el("p", { class: "muted small", text: "What they hold reads unknown above." }),
    el("ul", { class: "factory-work-refs", role: "list", id: "factory-work-gaps" }, ...m.gaps.map((g) =>
      el("li", { class: "small", text: `${FACTORY_WORK_GAPS[g.kind] ?? g.kind}${g.id ? ` ${g.id}` : ""}: ${g.why}` })))];
}
