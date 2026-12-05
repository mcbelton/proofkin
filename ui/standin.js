// Proofkin web UI: the Stand-in card (docs/stand-in.md). It shows whether the stand-in is on,
// when you count as away and whether you are now, and the label its replies carry. Its dialog
// changes every setting `proofkin standin` changes, through /api/standin, with each error
// next to the field the server names, and tries a question as `proofkin standin ask` does,
// keeping nothing. Uses app.js helpers: $, el, api, toast, stamp and confirmDialog.
"use strict";

const standinState = { info: null, tab: "general", editing: null, opener: "standin-open" };

// The control (or group) each field the server names in an error belongs to.
const STANDIN_FIELDS = {
  enabled: "standin-enabled",
  away: "standin-away",
  label: "standin-label",
  model: "standin-model",
  agent: "standin-agent",
  retention: "standin-retention",
  audience: "standin-audience",
  "audience.everyone": "standin-audience",
  "audience.allow": "standin-allow",
  "audience.deny": "standin-deny",
  labels: "standin-labels",
  escalation: "standin-esc-name",
  "escalation.name": "standin-esc-name",
  "escalation.teams_user": "standin-esc-user",
  limits: "standin-per-day",
  "limits.per_asker_per_day": "standin-per-day",
  "limits.chat_cooldown": "standin-cooldown",
  name: "standin-topic-name",
  about: "standin-topic-about",
  knowledge: "standin-topic-knowledge",
  skills: "standin-topic-skills",
  mcp: "standin-topic-mcp",
  mode: "standin-topic-mode",
  subject: "standin-never-subject",
  asker: "standin-try-asker",
  question: "standin-try-question",
};

const STANDIN_AWAY = {
  auto: "Follows your Outlook automatic replies",
  on: "Always away",
  off: "Never away",
};

const STANDIN_DECISIONS = {
  answer: ["Answers", "badge ok"],
  "take-message": ["Takes a message", "badge"],
  skip: ["No reply", "badge neutral"],
  "answer-candidate": ["Left to the model", "badge neutral"],
};

const STANDIN_MODEL_HINT = "The model that picks the topic and answers. Leave it empty for the profile's default model.";

async function loadStandin() {
  try {
    standinState.info = await api("/api/standin");
  } catch (err) {
    $("#standin").replaceChildren();
    $("#standin-card-error").textContent = `Couldn't read the stand-in: ${err.message}`;
    return;
  }
  $("#standin-card-error").textContent = "";
  renderStandin();
}

/// "a", "a and b", "a, b and c".
function standinJoin(items) {
  return items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`;
}

/// Whether you count as away now, in words, and where that comes from.
function standinAwayNow(away) {
  if (away.setting === "on") return "Yes: you set it to always";
  if (away.setting === "off") return "No: you set it to never";
  if (away.away) {
    const until = away.until_ms ? `until ${stamp(away.until_ms)}` : "with no end date";
    return `Yes: your automatic replies are on, ${until}`;
  }
  const replies = away.read?.replies;
  if (!replies) return "No: your automatic replies haven't been read yet";
  if (replies.status === "scheduled" && replies.start_ms > Date.now()) {
    return `No: your automatic replies start ${stamp(replies.start_ms)}`;
  }
  return "No: your automatic replies are off";
}

function renderStandin() {
  const info = standinState.info;
  if (!info) return;
  const toggle = $("#standin-toggle");
  toggle.hidden = false;
  toggle.textContent = info.enabled ? "Turn off" : "Turn on";
  const status = info.active ? "Answering now"
    : `Not answering now: ${standinJoin(info.inactive.map((why) => why.reason))}`;
  const away = info.away;
  const facts = el("dl", { class: "facts" },
    el("dt", { text: "Status" }),
    el("dd", {}, el("span", { class: info.enabled ? "badge ok" : "badge neutral", text: info.enabled ? "On" : "Off" }), ` ${status}`),
    el("dt", { text: "Away mode" }),
    el("dd", { text: STANDIN_AWAY[away.setting] ?? away.setting_shown }),
    el("dt", { text: "Away now" }),
    el("dd", { text: standinAwayNow(away) }),
    el("dt", { text: "Label" }),
    el("dd", { text: info.label.text }),
    el("dt", { text: "Topics" }),
    el("dd", { text: info.topics.length ? info.topics.map((t) => t.name).join(", ") : "None yet" }));
  const notes = [];
  if (away.failing) {
    notes.push(el("p", { class: "small warn-text", text: `Reading your automatic replies fails since ${stamp(away.failing.since_ms)}: ${away.failing.why}` }));
  }
  if (away.read) notes.push(el("p", { class: "muted small", text: `Automatic replies last read ${stamp(away.read.at_ms)}.` }));
  $("#standin").replaceChildren(facts, ...notes);
  if ($("#standin-dialog").open) {
    renderStandinTopics();
    renderStandinNever();
  }
}

// ---------- the dialog ----------

function selectStandinTab(name, focus = false) {
  standinState.tab = name;
  for (const tab of document.querySelectorAll("#standin-tabs [role=tab]")) {
    const on = tab.dataset.tab === name;
    tab.setAttribute("aria-selected", String(on));
    tab.tabIndex = on ? 0 : -1;
    $(`#${tab.getAttribute("aria-controls")}`).hidden = !on;
    if (on && focus) tab.focus();
  }
}

async function openStandin(tab, opener) {
  try {
    standinState.info = await api("/api/standin");
  } catch (err) {
    $("#standin-card-error").textContent = `Couldn't read the stand-in: ${err.message}`;
    return;
  }
  $("#standin-card-error").textContent = "";
  standinState.opener = opener;
  renderStandin();
  for (const form of document.querySelectorAll("#standin-dialog form")) standinClearErrors(form);
  standinFillGeneral();
  standinFillRules();
  standinFillTopic(null);
  $("#standin-never-subject").value = "";
  renderStandinTopics();
  renderStandinNever();
  selectStandinTab(tab);
  $("#standin-dialog").showModal();
  if (tab === "try") $("#standin-try-asker").focus();
  else $(`#standin-tab-${tab}`).focus();
}

/// The control the server's `field` names, if the form shows one.
function standinFieldId(field) {
  if (!field) return null;
  return STANDIN_FIELDS[field] ?? (field.startsWith("mcp.") ? "standin-topic-mcp" : null);
}

function standinClearErrors(form) {
  for (const p of form.querySelectorAll(".field-error")) p.textContent = "";
  for (const n of form.querySelectorAll('[aria-invalid="true"]')) n.removeAttribute("aria-invalid");
}

/// Shows `err` next to the field it names, in the server's words, and moves focus there;
/// an error that names no field of `form` shows in `formError`.
function standinShowError(form, err, formError) {
  const id = standinFieldId(err.body?.field);
  const target = id ? document.getElementById(id) : null;
  if (!target || !form.contains(target)) {
    $(formError).textContent = err.message;
    return;
  }
  $(`#${id}-error`).textContent = err.message;
  const group = target.localName === "fieldset";
  const controls = group ? target.querySelectorAll("input, textarea") : [target];
  for (const c of controls) c.setAttribute("aria-invalid", "true");
  (group ? target.querySelector("input:checked") ?? controls[0] ?? target : target).focus();
}

/// Runs `work` with `button` disabled and saying `busy` ("Saving…").
async function standinBusy(button, busy, work) {
  const text = button.textContent;
  button.disabled = true;
  button.textContent = busy;
  try {
    return await work();
  } finally {
    button.disabled = false;
    button.textContent = text;
  }
}

function standinChecked(name) {
  return document.querySelector(`input[name="${name}"]:checked`)?.value ?? null;
}

function standinCheck(name, value) {
  for (const radio of document.querySelectorAll(`input[name="${name}"]`)) radio.checked = radio.value === value;
}

/// A list typed with commas, its entries trimmed.
function standinSplit(text) {
  return text.split(",").map((s) => s.trim()).filter(Boolean);
}

function standinSame(a, b) {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

async function standinPut(body) {
  return api("/api/standin", { method: "PUT", body: JSON.stringify(body) });
}

// ---------- General ----------

function standinFillGeneral() {
  const info = standinState.info;
  $("#standin-enabled").checked = info.enabled;
  standinCheck("standin-away", info.away.setting);
  const label = $("#standin-label");
  label.value = info.label.set ?? "";
  label.setAttribute("placeholder", info.label.default_text);
  standinLabelPreview();
  $("#standin-model").value = info.model.set ?? "";
  const uses = info.model.uses;
  $("#standin-model-hint").textContent = uses
    ? `${STANDIN_MODEL_HINT} It uses ${uses.model} (${uses.provider}) now.` : STANDIN_MODEL_HINT;
  const problem = $("#standin-model-problem");
  problem.textContent = info.model.problem ?? "";
  problem.hidden = !info.model.problem;
  $("#standin-agent").value = info.agent.set ?? "";
  $("#standin-agent-now").textContent = `Now: ${info.agent.shown}`;
  $("#standin-retention").value = `${info.retention.days}d`;
}

/// The label as replies will carry it, as the server makes it from what is typed.
function standinLabelPreview() {
  const typed = $("#standin-label").value.trim();
  const preview = $("#standin-label-preview");
  if (!typed) {
    preview.textContent = `Replies start with: ${standinState.info.label.default_text}. This is the default.`;
  } else if (typed.endsWith("(AI)")) {
    preview.textContent = `Replies start with: ${typed}.`;
  } else {
    preview.textContent = `Replies start with: ${typed} (AI). "(AI)" is added so askers know it is an AI.`;
  }
}

async function standinSaveGeneral() {
  const form = $("#standin-general-form");
  const info = standinState.info;
  standinClearErrors(form);
  const body = {};
  const enabled = $("#standin-enabled").checked;
  if (enabled !== info.enabled) body.enabled = enabled;
  const away = standinChecked("standin-away");
  if (away && away !== info.away.setting) body.away = away;
  const label = $("#standin-label").value;
  if (label.trim() !== (info.label.set ?? "")) body.label = label;
  const model = $("#standin-model").value;
  if (model.trim() !== (info.model.set ?? "")) body.model = model;
  const agent = $("#standin-agent").value;
  if (agent.trim() !== (info.agent.set ?? "")) body.agent = agent;
  const retention = $("#standin-retention").value;
  if (retention.trim() !== `${info.retention.days}d`) body.retention = retention;
  if (!Object.keys(body).length) {
    toast("Nothing to save: no setting changed");
    return;
  }
  try {
    standinState.info = await standinBusy($("#standin-general-submit"), "Saving…", () => standinPut(body));
  } catch (err) {
    standinShowError(form, err, "#standin-general-error");
    return;
  }
  renderStandin();
  standinFillGeneral();
  toast("Stand-in settings saved");
}

// ---------- Who and limits ----------

function standinAudienceMode(audience) {
  if (!audience.everyone) return "allow";
  return audience.deny.length ? "deny" : "everyone";
}

function standinShowAudience() {
  const mode = standinChecked("standin-audience");
  $("#standin-allow-field").hidden = mode !== "allow";
  $("#standin-deny-field").hidden = mode !== "deny";
}

function standinFillRules() {
  const info = standinState.info;
  standinCheck("standin-audience", standinAudienceMode(info.audience));
  $("#standin-allow").value = info.audience.allow.join(", ");
  $("#standin-deny").value = info.audience.deny.join(", ");
  standinShowAudience();
  $("#standin-labels").value = info.labels.labels.join(", ");
  $("#standin-esc-name").value = info.escalation?.name ?? "";
  $("#standin-esc-user").value = info.escalation?.teams_user ?? "";
  $("#standin-per-day").value = String(info.limits.per_asker_per_day);
  $("#standin-cooldown").value = info.limits.chat_cooldown;
}

/// The settings of the rules form that differ from the saved ones, as the endpoint takes them.
function standinRulesChanges() {
  const info = standinState.info;
  const body = {};
  const mode = standinChecked("standin-audience");
  const saved = standinAudienceMode(info.audience);
  if (mode === "everyone" && saved !== "everyone") body.audience = { everyone: true };
  for (const list of ["allow", "deny"]) {
    const typed = $(`#standin-${list}`).value;
    if (mode === list && (saved !== list || !standinSame(standinSplit(typed), info.audience[list]))) {
      body.audience = { [list]: typed };
    }
  }
  const labels = $("#standin-labels").value;
  if (!standinSame(standinSplit(labels), info.labels.labels)) body.labels = labels;
  const name = $("#standin-esc-name").value;
  const user = $("#standin-esc-user").value.trim();
  const contact = info.escalation;
  if (!name.trim() && !user) {
    if (contact) body.escalation = null;
  } else if (name.trim() !== contact?.name || user !== (contact?.teams_user ?? "")) {
    body.escalation = { name, teams_user: user || null };
  }
  const limits = {};
  const perDay = $("#standin-per-day").value.trim();
  if (perDay !== String(info.limits.per_asker_per_day)) {
    limits.per_asker_per_day = /^\d+$/.test(perDay) ? Number(perDay) : perDay;
  }
  const cooldown = $("#standin-cooldown").value.trim();
  if (cooldown !== info.limits.chat_cooldown) limits.chat_cooldown = cooldown;
  if (Object.keys(limits).length) body.limits = limits;
  return body;
}

async function standinSaveRules() {
  const form = $("#standin-rules-form");
  standinClearErrors(form);
  const body = standinRulesChanges();
  if (!Object.keys(body).length) {
    toast("Nothing to save: no setting changed");
    return;
  }
  try {
    standinState.info = await standinBusy($("#standin-rules-submit"), "Saving…", () => standinPut(body));
  } catch (err) {
    standinShowError(form, err, "#standin-rules-error");
    return;
  }
  renderStandin();
  standinFillRules();
  toast("Stand-in settings saved");
}

// ---------- never-answer subjects ----------

function renderStandinNever() {
  const never = standinState.info.never;
  const list = $("#standin-never-list");
  if (!never.subjects.length) {
    list.replaceChildren(el("li", { class: "empty", text: "None: it may answer any question on its topics." }));
    return;
  }
  list.replaceChildren(...never.subjects.map((subject) => el("li", {},
    el("span", { class: "standin-grow", text: subject }),
    el("button", {
      type: "button", class: "btn small danger", "aria-label": `Remove ${subject}`,
      onclick: () => standinRemoveNever(subject),
    }, "Remove"))));
}

async function standinAddNever() {
  const form = $("#standin-never-form");
  standinClearErrors(form);
  $("#standin-never-list-error").textContent = "";
  const subject = $("#standin-never-subject").value;
  try {
    standinState.info = await standinBusy($("#standin-never-submit"), "Adding…", () =>
      api("/api/standin/never", { method: "POST", body: JSON.stringify({ subject }) }));
  } catch (err) {
    standinShowError(form, err, "#standin-never-subject-error");
    return;
  }
  $("#standin-never-subject").value = "";
  renderStandin();
  renderStandinNever();
  $("#standin-never-subject").focus();
  toast(`It never answers ${subject.trim()} now`);
}

async function standinRemoveNever(subject) {
  const ok = await confirmDialog({
    title: `Stop never answering ${subject}?`,
    body: "Questions on it may then get an answer from a topic. You can add it again.",
    confirm: "Remove subject",
    danger: true,
  });
  if (!ok) return;
  $("#standin-never-list-error").textContent = "";
  try {
    standinState.info = await api(`/api/standin/never/${encodeURIComponent(subject)}`, { method: "DELETE" });
  } catch (err) {
    $("#standin-never-list-error").textContent = err.message;
    return;
  }
  renderStandin();
  renderStandinNever();
  $("#standin-never-subject").focus();
  toast(`${subject} removed`);
}

// ---------- topics ----------

/// What a topic answers from, in words.
function standinUses(topic) {
  const parts = [];
  if (topic.knowledge.length) parts.push(`Knowledge: ${topic.knowledge.join(", ")}`);
  if (topic.skills.length) parts.push(`Skills: ${topic.skills.join(", ")}`);
  const tools = Object.entries(topic.mcp ?? {}).map(([server, names]) => `${server} (${names.join(", ")})`);
  if (tools.length) parts.push(`Tools: ${tools.join("; ")}`);
  return parts.join(" · ");
}

function renderStandinTopics() {
  const topics = standinState.info.topics;
  const list = $("#standin-topic-list");
  if (!topics.length) {
    list.replaceChildren(el("li", { class: "empty", text: "No topics yet: add one below, and it answers questions on it." }));
    return;
  }
  list.replaceChildren(...topics.map((topic) => el("li", { class: "standin-topic" },
    el("div", { class: "who" },
      el("span", { class: "name", text: topic.name }),
      el("span", { class: "sub" },
        el("span", { class: topic.mode === "answer" ? "badge ok" : "badge neutral", text: topic.mode === "answer" ? "Answers" : "Takes messages" }),
        topic.description),
      el("span", { class: "muted small", text: standinUses(topic) }),
      topic.warning ? el("span", { class: "small warn-text", text: topic.warning }) : null),
    el("div", { class: "head-actions" },
      el("button", { type: "button", class: "btn small", "aria-label": `Change ${topic.name}`, onclick: () => standinEditTopic(topic.name) }, "Change"),
      el("button", { type: "button", class: "btn small danger", "aria-label": `Remove ${topic.name}`, onclick: () => standinRemoveTopic(topic.name) }, "Remove")))));
}

/// A checkbox for one of the names a topic picks from.
function standinPick(cls, value, checked, ...text) {
  return el("label", { class: "check" },
    el("input", { type: "checkbox", class: cls, value, checked }),
    el("span", {}, ...text));
}

/// The topic form, empty to add a topic or filled with `topic` to change it, offering what
/// the profile has and what the topic picks already.
function standinFillTopic(topic) {
  const info = standinState.info;
  const form = $("#standin-topic-form");
  standinClearErrors(form);
  standinState.editing = topic?.name ?? null;
  $("#standin-topic-h").textContent = topic ? `Change ${topic.name}` : "Add a topic";
  $("#standin-topic-submit").textContent = topic ? "Save topic" : "Add topic";
  const name = $("#standin-topic-name");
  name.value = topic?.name ?? "";
  if (topic) name.setAttribute("readonly", "");
  else name.removeAttribute("readonly");
  $("#standin-topic-about").value = topic?.description ?? "";
  standinCheck("standin-topic-mode", topic?.mode ?? "answer");

  const knowledge = new Map(info.offer.knowledge.map((k) => [k.name, k.m365_labels]));
  for (const k of topic?.knowledge ?? []) if (!knowledge.has(k)) knowledge.set(k, null);
  $("#standin-topic-knowledge-list").replaceChildren(...(knowledge.size
    ? [...knowledge].map(([k, labels]) => standinPick("standin-knowledge", k, topic?.knowledge.includes(k), k,
      labels ? el("span", { class: "muted small", text: ` (from Microsoft 365${labels.length ? `, labeled ${labels.join(", ")}` : ""})` }) : null))
    : [el("p", { class: "muted small", text: "Your knowledge base has no topics yet: add some in Knowledge first." })]));

  const skills = new Map(info.offer.skills.map((s) => [s.name, s.description]));
  for (const s of topic?.skills ?? []) if (!skills.has(s)) skills.set(s, "");
  $("#standin-topic-skills-list").replaceChildren(...(skills.size
    ? [...skills].map(([s, about]) => standinPick("standin-skill", s, topic?.skills.includes(s), s,
      about ? el("span", { class: "muted small", text: ` ${about}` }) : null))
    : [el("p", { class: "muted small", text: "This profile has no skills." })]));

  const picked = topic?.mcp ?? {};
  const servers = info.offer.mcp.map((s) => ({ ...s, tools: [...(s.tools ?? [])] }));
  for (const [server, tools] of Object.entries(picked)) {
    const known = servers.find((s) => s.name === server);
    if (!known) servers.push({ name: server, tools: [...tools], paused: false });
    else if (known.tools?.length) for (const t of tools) if (!known.tools.includes(t)) known.tools.push(t);
  }
  $("#standin-topic-mcp-list").replaceChildren(...(servers.length
    ? servers.map((server) => el("fieldset", { class: "standin-mcp-server" },
      el("legend", { text: server.paused ? `${server.name} (paused)` : server.name }),
      server.tools?.length
        ? el("div", { class: "share-checks" }, ...server.tools.map((tool) => {
          const pick = standinPick("standin-mcp-tool", tool, picked[server.name]?.includes(tool), tool);
          pick.querySelector("input").dataset.server = server.name;
          return pick;
        }))
        : el("label", { class: "field" },
          el("span", { text: "Tools to allow, separated by commas" }),
          el("input", { type: "text", class: "standin-mcp-tools", "data-server": server.name, spellcheck: "false", autocomplete: "off", value: (picked[server.name] ?? []).join(", ") }))))
    : [el("p", { class: "muted small", text: "This profile has no MCP servers a topic can use." })]));
}

/// The topic the form describes, as PUT /api/standin/topics/{name} takes it.
function standinTopicBody() {
  const values = (cls) => [...document.querySelectorAll(`#standin-topic-form input.${cls}`)].filter((c) => c.checked).map((c) => c.value);
  const mcp = {};
  for (const c of document.querySelectorAll("#standin-topic-form input.standin-mcp-tool")) {
    if (c.checked) (mcp[c.dataset.server] ??= []).push(c.value);
  }
  for (const input of document.querySelectorAll("#standin-topic-form input.standin-mcp-tools")) {
    const tools = standinSplit(input.value);
    if (tools.length) mcp[input.dataset.server] = tools;
  }
  return {
    about: $("#standin-topic-about").value,
    knowledge: values("standin-knowledge"),
    skills: values("standin-skill"),
    mcp,
    mode: standinChecked("standin-topic-mode") ?? "answer",
  };
}

function standinEditTopic(name) {
  const topic = standinState.info.topics.find((t) => t.name === name);
  if (!topic) return;
  standinFillTopic(topic);
  $("#standin-topic-about").focus();
}

async function standinSaveTopic() {
  const form = $("#standin-topic-form");
  standinClearErrors(form);
  const name = $("#standin-topic-name").value.trim();
  if (!name) {
    standinShowError(form, { message: "Give the topic a name, like payments-release.", body: { field: "name" } }, "#standin-topic-error");
    return;
  }
  const editing = standinState.editing;
  if (!editing && standinState.info.topics.some((t) => t.name === name)) {
    const ok = await confirmDialog({
      title: `Replace the topic ${name}?`,
      body: "It already has a topic of that name: saving replaces what that topic covers and picks.",
      confirm: "Replace topic",
      danger: true,
    });
    if (!ok) return;
  }
  const body = standinTopicBody();
  try {
    standinState.info = await standinBusy($("#standin-topic-submit"), "Saving…", () =>
      api(`/api/standin/topics/${encodeURIComponent(name)}`, { method: "PUT", body: JSON.stringify(body) }));
  } catch (err) {
    standinShowError(form, err, "#standin-topic-error");
    return;
  }
  renderStandin();
  renderStandinTopics();
  standinFillTopic(null);
  $("#standin-topic-name").focus();
  toast(editing ? `Topic ${name} saved` : `Topic ${name} added`);
}

async function standinRemoveTopic(name) {
  const ok = await confirmDialog({
    title: `Remove the topic ${name}?`,
    body: "It no longer answers questions on it. Its knowledge, skills and tools stay in your profile.",
    confirm: "Remove topic",
    danger: true,
  });
  if (!ok) return;
  $("#standin-topic-list-error").textContent = "";
  try {
    standinState.info = await api(`/api/standin/topics/${encodeURIComponent(name)}`, { method: "DELETE" });
  } catch (err) {
    $("#standin-topic-list-error").textContent = err.message;
    return;
  }
  if (standinState.editing === name) standinFillTopic(null);
  renderStandin();
  renderStandinTopics();
  $("#standin-panel-topics").focus();
  toast(`Topic ${name} removed`);
}

// ---------- Try it ----------

function renderStandinTry(trial) {
  const [word, cls] = STANDIN_DECISIONS[trial.decision] ?? [trial.decision, "badge neutral"];
  const asker = trial.asker.email && trial.asker.email !== trial.asker.name
    ? `${trial.asker.name} <${trial.asker.email}>` : trial.asker.name;
  const sources = trial.sources ?? [];
  $("#standin-try-result").replaceChildren(...[
    el("h4", { text: "Decision" }),
    el("p", {}, el("span", { class: cls, text: word }), el("span", { class: "muted small", text: ` by rule ${trial.rule}` })),
    el("h4", { text: "Why" }),
    trial.reasons.length > 1
      ? el("ol", { class: "plain-list" }, ...trial.reasons.map((reason) => el("li", { text: reason })))
      : el("p", { text: trial.reason }),
    trial.topic ? el("p", { class: "small" }, el("span", { class: "muted", text: "Topic: " }), trial.topic) : null,
    sources.length ? el("h4", { text: "Sources" }) : null,
    sources.length ? el("ul", { class: "plain-list" }, ...sources.map((s) =>
      el("li", { text: [s.title, s.section, s.link].filter(Boolean).join(" · ") }))) : null,
    el("h4", { text: "What the asker sees" }),
    el("p", { class: "muted small", text: `${asker} asked: ${trial.question}` }),
    trial.reply
      ? el("p", { class: "standin-reply", text: trial.reply })
      : el("p", { class: "muted", text: "Nothing: the asker gets no reply." }),
    el("p", { class: "muted small", text: `${trial.note.charAt(0).toUpperCase()}${trial.note.slice(1)}.` }),
  ].filter(Boolean));
}

async function standinTry() {
  const form = $("#standin-try-form");
  standinClearErrors(form);
  const body = { asker: $("#standin-try-asker").value, question: $("#standin-try-question").value };
  let trial;
  try {
    trial = await standinBusy($("#standin-try-submit"), "Trying…", () =>
      api("/api/standin/try", { method: "POST", body: JSON.stringify(body) }));
  } catch (err) {
    $("#standin-try-result").replaceChildren();
    standinShowError(form, err, "#standin-try-error");
    return;
  }
  renderStandinTry(trial);
}

// ---------- the card's toggle ----------

async function standinToggle() {
  const info = standinState.info;
  if (!info) return;
  const on = !info.enabled;
  $("#standin-card-error").textContent = "";
  try {
    standinState.info = await standinBusy($("#standin-toggle"), on ? "Turning on…" : "Turning off…", () => standinPut({ enabled: on }));
  } catch (err) {
    $("#standin-card-error").textContent = err.message;
    return;
  }
  renderStandin();
  toast(on ? "Stand-in on: it answers while you are away" : "Stand-in off");
}

// ---------- wiring ----------
(function initStandin() {
  const dialog = $("#standin-dialog");
  const submit = (form, save) => $(form).addEventListener("submit", (e) => {
    e.preventDefault();
    return save();
  });
  $("#standin-toggle").addEventListener("click", () => standinToggle());
  $("#standin-open").addEventListener("click", () => openStandin("general", "standin-open"));
  $("#standin-try-open").addEventListener("click", () => openStandin("try", "standin-try-open"));
  $("#standin-close").addEventListener("click", () => dialog.close());
  for (const id of ["#standin-general-cancel", "#standin-rules-cancel", "#standin-try-cancel"]) {
    $(id).addEventListener("click", () => dialog.close());
  }
  $("#standin-topic-cancel").addEventListener("click", () => {
    standinFillTopic(null);
    $("#standin-topic-name").focus();
  });
  dialog.addEventListener("close", () => {
    document.getElementById(standinState.opener)?.focus();
  });
  const tablist = $("#standin-tabs");
  tablist.addEventListener("click", (e) => {
    const tab = e.target.closest("[role=tab]");
    if (tab) selectStandinTab(tab.dataset.tab);
  });
  tablist.addEventListener("keydown", (e) => {
    const tabs = [...tablist.querySelectorAll("[role=tab]")];
    const i = tabs.findIndex((t) => t.dataset.tab === standinState.tab);
    const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    selectStandinTab(tabs[(next + tabs.length) % tabs.length].dataset.tab, true);
  });
  $("#standin-label").addEventListener("input", standinLabelPreview);
  for (const radio of document.querySelectorAll('input[name="standin-audience"]')) {
    radio.addEventListener("change", standinShowAudience);
  }
  submit("#standin-general-form", standinSaveGeneral);
  submit("#standin-rules-form", standinSaveRules);
  submit("#standin-topic-form", standinSaveTopic);
  submit("#standin-never-form", standinAddNever);
  submit("#standin-try-form", standinTry);
})();
