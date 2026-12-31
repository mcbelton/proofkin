// Proofkin web UI: Set up answering here (#1847, docs/stand-in.md), a guided flow in a dialog
// over the Stand-in dialog that sets up answering in a chat, team or channel listed under Where
// it listens, through /api/standin/setup. Its steps, in order: Subject (the suggested subject,
// which the owner edits into the place's brief, then the place's topic, picked or made with no
// knowledge and no sources), Sources (a file, a link, a Microsoft 365 search, or learning from
// the place), Skills and read-only tools (those suggested for the subject), Rules (the mode,
// when, off-subject questions, the escalation contact and the topic's expert), Try it (five
// questions suggested from the place's recent ones, judged in a batch) and Practice, then go
// live. Each step saves what it sets as the Stand-in tab that sets it would (the agent saves it
// through the same code); Skip skips a step; Cancel or Escape leaves the flow, which the
// place's row in Places resumes at the step where it was left. Suggestions come only from the
// place it was opened for: an answer for another place, or for an earlier opening, is dropped.
// Focus moves to each new step's heading, a status line says what became of the step left and
// which step it is on, and each refusal shows next to its field in the server's words, keeping
// what was typed. Uses app.js's $, el, api, wholeWords, toast and attachLimits, and standin.js's
// standinState and helpers.
"use strict";

const standinSetup = {
  // The flow as the agent last answered it, and the place it sets up: as its requests name it
  // (`asked`) and by its key (standinPlaceKey).
  flow: null, asked: null, key: null,
  // The step shown (a step's ID, or "finished"), to tell when the flow moved to another.
  shown: null,
  // Each opening's number: what answers a request made for an earlier one is dropped.
  opening: 0,
  // Each step's suggestions since the flow opened, by the step's ID: { loading: true },
  // { error } or what the agent suggested.
  suggested: {},
  // Sources' file, once picked ({ name, data }); Try it's last batch, while it stays there, and
  // the questions it sent, by their fields' IDs; Rules' off-subject pick (null: the default).
  file: null, tried: null, sent: [], offPicked: null,
  // Reading the stand-in again once the flow closes, for a test to wait on.
  closing: null,
};

// What each step's main button says until the step is saved, with its icon.
const STANDIN_SETUP_SUBMIT = {
  subject: { text: "Save and continue", icon: "save" },
  sources: { text: "Save and continue", icon: "save" },
  skills: { text: "Save and continue", icon: "save" },
  rules: { text: "Save and continue", icon: "save" },
  "try-it": { text: "Try questions", icon: "chat" },
  "go-live": { text: "Save and finish", icon: "save" },
};

// The steps that suggest what they set, each read when the flow first shows it.
const STANDIN_SETUP_SUGGESTS = ["subject", "skills", "try-it"];

// Sources: what the step can give the topic.
const STANDIN_SETUP_SOURCES = [
  ["file", "A file"],
  ["link", "A link"],
  ["search", "A Microsoft 365 search"],
  ["learn", "Learn from this place"],
];

// Practice, then go live: each status, and what it means in the place.
const STANDIN_SETUP_STATUS = [
  ["practice", "Practice", "It posts nothing here: what it would have answered waits for you to grade under Waiting for you."],
  ["live", "Go live", "It posts its replies here, each labeled AI."],
  ["paused", "Paused", "It reads nothing here."],
];

/// The ID of the note under the row of the place `key` (standinPlaceKey) that says where its
/// flow is: the place's own, so a row drawn again, with places added or taken out before it,
/// keeps the ID its button's aria-describedby names (#2778). Each character an ID can't carry
/// as it is becomes `_` and its code, so no two places share one.
function standinSetupNoteId(key) {
  return `standin-setup-note-${key.replace(/[^a-z0-9-]/g, (c) => `_${c.charCodeAt(0).toString(16)}_`)}`;
}

/// The listed place `place` of `kind` as its row in Places offers to set up answering there:
/// Set up answering here, or Continue set-up once its flow was left at a step (`control`), and
/// under the row where its flow is (`note`), drawn with it. None for a channel not looked up
/// yet, which the flow can't name.
function standinSetupRow(kind, place, name) {
  const asked = standinLearnPlace(kind, place);
  if (!asked) return null;
  const progress = standinSavedPlace(kind, place)?.setup ?? null;
  const going = Boolean(progress && !progress.finished);
  const key = standinPlaceKey(asked);
  const noteId = standinSetupNoteId(key);
  const text = going ? "Continue set-up" : "Set up answering here";
  const control = el("button", {
    type: "button", class: "btn small standin-setup-open", "data-icon": going ? "run" : "start",
    "data-place": key, "aria-label": `${text}: ${name}`,
    "aria-describedby": progress ? noteId : null,
    onclick: (e) => standinSetupOpen(kind, place, e.currentTarget),
  }, text);
  const note = progress
    ? el("p", { class: "muted small standin-setup-progress", id: noteId }, ...wholeWords(`Set-up ${progress.shown}.`))
    : null;
  return { control, note };
}

/// The button in Places that opens the flow for the place `key` names, once it shows.
function standinSetupButton(key) {
  return [...document.querySelectorAll("#standin-listened-list button.standin-setup-open")]
    .find((button) => button.dataset.place === key) ?? null;
}

/// Opens the flow for the listed place `place` of `kind`, from `button` in its row. When Where
/// it listens has changes not saved (a place just added among them), it saves them first, as
/// Save changes does, for the flow sets up a place as saved; a refusal shows in the tab, in the
/// server's words, and the flow doesn't open. The flow starts at Subject, or resumes where it
/// was left.
async function standinSetupOpen(kind, place, button) {
  const form = $("#standin-listening-form");
  standinClearErrors(form);
  $("#standin-listening-error").textContent = "";
  const asked = standinLearnPlace(kind, place);
  const key = standinPlaceKey(asked);
  const opening = ++standinSetup.opening;
  let opener = button;
  if (JSON.stringify(standinListeningBody()) !== JSON.stringify(standinListeningSaved())) {
    let saved;
    try {
      saved = await standinBusy(button, "Saving…", () =>
        api("/api/standin/listening", { method: "PUT", body: JSON.stringify(standinListeningBody()) }));
    } catch (err) {
      standinShowError(form, err, "#standin-listening-error", standinListeningFields());
      return;
    }
    standinState.info = { ...standinState.info, listening: saved };
    standinFillListening();
    standinShowUnsaved();
    toast("Where it listens saved");
    opener = standinSetupButton(key) ?? button;
  }
  let flow;
  try {
    flow = await standinBusy(opener, "Opening…", () =>
      api("/api/standin/setup", { method: "POST", body: JSON.stringify({ place: asked }) }));
  } catch (err) {
    $("#standin-listening-error").textContent = err.message;
    if (opener.isConnected) opener.focus();
    return;
  }
  if (opening !== standinSetup.opening) return;
  prepareDialog("#standin-setup-dialog");
  Object.assign(standinSetup, {
    flow: null, asked, key, shown: null, suggested: {}, file: null, tried: null, sent: [], offPicked: null,
  });
  standinWords($("#standin-setup-h"), `Set up answering in ${flow.name}`);
  $("#standin-setup-dialog").showModal();
  await standinSetupShow(flow);
}

/// Where the flow is, in words: "Step 2 of 6: Sources.", or that it is finished.
function standinSetupWhere() {
  const flow = standinSetup.flow;
  if (flow.finished) return `Set-up finished in ${flow.name}.`;
  const at = flow.steps.findIndex((step) => step.id === flow.step);
  return `Step ${at + 1} of ${flow.steps.length}: ${flow.steps[at].shown}.`;
}

/// Shows `flow` as the agent answered it: its steps with what became of each, then the step it
/// is at, or that it is finished. When it opened or moved to another step, the step is drawn
/// anew, focus goes to its heading, the status line says what became of the step it left and
/// which it is on, and the step's suggestions are read; else the step keeps what is typed.
async function standinSetupShow(flow) {
  const before = standinSetup.shown;
  standinSetup.flow = flow;
  standinSetupDrawProgress();
  const at = flow.finished ? "finished" : flow.step;
  renderStandinSetupSteps();
  if (at === before) {
    standinSetupShowTopic();
    return;
  }
  standinSetup.shown = at;
  standinSetup.tried = null;
  $("#standin-setup-error").textContent = "";
  renderStandinSetupStep();
  const left = flow.steps.find((step) => step.id === before && step.state);
  standinWords($("#standin-setup-announce"), `${left ? `${left.shown} ${left.state}. ` : ""}${standinSetupWhere()}`);
  $("#standin-setup-step-h").focus();
  await standinSetupSuggestFor(at);
}

/// The flow's steps, in order, each with what became of it, the one it is on marked.
function renderStandinSetupSteps() {
  const flow = standinSetup.flow;
  $("#standin-setup-steps").replaceChildren(...flow.steps.map((step) => {
    const state = step.state === "saved" ? ["Saved", "badge ok"] : step.state === "skipped" ? ["Skipped", "badge neutral"] : null;
    return el("li", { class: step.current ? "standin-setup-at" : null, "aria-current": step.current ? "step" : null },
      el("span", { class: "standin-setup-step-name" }, ...wholeWords(step.shown)),
      step.current ? el("span", { class: "badge", text: "Now" }) : null,
      state ? el("span", { class: state[1], text: state[0] }) : null);
  }));
}

/// Draws the step the flow shows: its heading, its fields as the flow has them, and its buttons.
function renderStandinSetupStep() {
  const flow = standinSetup.flow;
  const at = standinSetup.shown;
  const build = {
    subject: standinSetupSubject, sources: standinSetupSources, skills: standinSetupSkills, rules: standinSetupRules,
    "try-it": standinSetupTry, "go-live": standinSetupGoLive, finished: standinSetupFinished,
  }[at];
  const index = flow.steps.findIndex((step) => step.id === at);
  standinWords($("#standin-setup-step-h"), index < 0 ? "All steps done" : `Step ${index + 1} of ${flow.steps.length}: ${flow.steps[index].shown}`);
  $("#standin-setup-body").replaceChildren(...build(flow).filter(Boolean));
  if (at === "sources") standinSetupShowSourceKind();
  $("#standin-setup-skip").hidden = at === "finished";
  standinSetupSubmitShown();
}

/// What the main button says: the step's (Try questions, Save and finish…), Continue once Try
/// it judged its batch, and Done once the flow is finished.
function standinSetupSubmitShown() {
  const at = standinSetup.shown;
  const button = $("#standin-setup-submit");
  const { text, icon } = at === "finished" ? { text: "Done", icon: null }
    : at === "try-it" && standinSetup.tried ? { text: "Continue", icon: "next" }
      : STANDIN_SETUP_SUBMIT[at];
  button.textContent = text;
  if (icon) button.setAttribute("data-icon", icon);
  else button.removeAttribute("data-icon");
}

// ---------- fields ----------

/// A field of a step: `label` above `control`, then its hint and `more` (a count), then where
/// the server's refusal of it shows, `control` described by them.
function standinSetupField(control, label, hint, ...more) {
  const id = control.id;
  const described = [hint ? `${id}-hint` : null, ...more.map((node) => node.id), `${id}-error`];
  control.setAttribute("aria-describedby", described.filter(Boolean).join(" "));
  return el("div", { class: "field" },
    el("label", { for: id }, label),
    control,
    hint ? el("span", { class: "muted small", id: `${id}-hint` }, ...wholeWords(hint)) : null,
    ...more,
    el("p", { class: "form-error field-error", id: `${id}-error`, role: "alert" }));
}

/// A group of a step's choices, `id`: its legend, `children`, its hint, then where the server's
/// refusal of it shows.
function standinSetupGroup(id, legend, hint, ...children) {
  return el("fieldset", { class: "field", id, "aria-describedby": `${hint ? `${id}-hint ` : ""}${id}-error` },
    el("legend", {}, ...wholeWords(legend)),
    ...children,
    hint ? el("span", { class: "muted small", id: `${id}-hint` }, ...wholeWords(hint)) : null,
    el("p", { class: "form-error field-error", id: `${id}-error`, role: "alert" }));
}

/// A choice of the radio group `name`.
function standinSetupRadio(name, value, checked, text) {
  return el("label", { class: "check" },
    el("input", { type: "radio", name, value, checked }),
    el("span", {}, ...wholeWords(text)));
}

/// A text box `id` of a step, holding `value`.
function standinSetupInput(id, value = "", attrs = {}) {
  const input = el(attrs.rows ? "textarea" : "input", { id, ...(attrs.rows ? {} : { type: "text" }), autocomplete: "off", ...attrs });
  input.value = value ?? "";
  return input;
}

/// The controls each field the server names in a refusal of the step `step` belongs to; any
/// other refusal shows under the step.
function standinSetupFields(step) {
  switch (step) {
    case "subject":
      return {
        brief: "standin-setup-brief", about: "standin-setup-about", name: "standin-setup-topic-name",
        topic: $("#standin-setup-topic")?.value ? "standin-setup-topic" : "standin-setup-topic-name",
      };
    case "sources":
      return {
        source: "standin-setup-source-kind", learn: "standin-setup-source-kind",
        "source.file": "standin-setup-file", "source.link": "standin-setup-link",
        "source.search": "standin-setup-query", "source.search.query": "standin-setup-query",
        "source.weekly": "standin-setup-weekly", "learn.days": "standin-setup-days", "learn.experts": "standin-setup-experts",
      };
    case "skills": {
      const fields = { skills: "standin-setup-skills", mcp: "standin-setup-tools" };
      for (const box of document.querySelectorAll("#standin-setup-tools input")) fields[`mcp.${box.dataset.server}`] = "standin-setup-tools";
      return fields;
    }
    case "rules":
      return {
        mode: "standin-setup-mode", when: "standin-setup-when", off_subject: "standin-setup-off-subject",
        escalation: "standin-setup-esc-name", "escalation.name": "standin-setup-esc-name",
        "escalation.teams_user": "standin-setup-esc-user", expert: "standin-setup-expert",
      };
    case "try-it": {
      const fields = { asker: "standin-setup-asker", questions: "standin-setup-questions" };
      standinSetup.sent.forEach((id, i) => { fields[`questions[${i}]`] = id; });
      return fields;
    }
    case "go-live":
      return { status: "standin-setup-place-status" };
    default:
      return {};
  }
}

// ---------- suggestions ----------

/// Where a step's suggestions show, under `heading`, after what they come from (`about`). It
/// takes the focus while they are read again from inside it, so the focus never falls out of
/// the dialog.
function standinSetupSuggestedBox(heading, about) {
  return el("section", { class: "standin-setup-suggested", "aria-labelledby": "standin-setup-suggested-h", tabindex: "-1" },
    el("h4", { id: "standin-setup-suggested-h", text: heading }),
    el("p", { class: "muted small" }, ...wholeWords(about)),
    el("div", { class: "standin-setup-suggested-body", id: "standin-setup-suggested" }));
}

/// Reads what the step `step` suggests, only from the flow's place, when it suggests and hasn't
/// since the flow opened, or `again`. An answer for another place or an earlier opening is
/// dropped; one that comes shows in its step, and the status line says so.
async function standinSetupSuggestFor(step, again = false) {
  if (!STANDIN_SETUP_SUGGESTS.includes(step)) return;
  if (standinSetup.suggested[step] && !again) {
    standinSetupShowSuggested();
    return;
  }
  const { opening, asked, key } = standinSetup;
  // While it reads again, the step keeps what was suggested before.
  const was = standinSetup.suggested[step];
  standinSetup.suggested[step] = { loading: true, was: was?.loading ? was.was : was };
  standinSetupShowSuggested();
  let answer;
  try {
    answer = await api(`/api/standin/setup/${step}/suggest`, { method: "POST", body: JSON.stringify({ place: asked }) });
  } catch (err) {
    if (opening !== standinSetup.opening) return;
    standinSetup.suggested[step] = { error: err.message };
    standinSetupShowSuggested();
    return;
  }
  if (opening !== standinSetup.opening || standinPlaceKey(answer.place) !== key) return;
  standinSetup.suggested[step] = answer.suggested;
  standinSetupShowSuggested();
  if (standinSetup.shown === step) standinWords($("#standin-setup-announce"), standinSetupSuggestedWords(step, answer.suggested));
}

/// What the status line says once the step `step`'s suggestions (`got`) show.
function standinSetupSuggestedWords(step, got) {
  if (step === "subject") return got.subject ? `Suggested subject: ${got.subject}.` : "No subject to suggest.";
  if (step === "skills") {
    const n = got.skills.length + got.tools.length;
    return n ? `${n} ${n === 1 ? "skill or tool" : "skills and tools"} suggested for the subject, ticked.` : "No skill or tool to suggest.";
  }
  const n = got.questions.length;
  return n ? `${n} ${n === 1 ? "question" : "questions"} suggested to try.` : "No question to suggest.";
}

/// Shows the suggestions of the step shown, as they are: being read, why they couldn't be, or
/// what was suggested, with Suggest again. Focus inside the box stays there: on Suggest again,
/// or on the box while it reads.
function standinSetupShowSuggested() {
  const at = standinSetup.shown;
  const box = $("#standin-setup-suggested");
  const got = standinSetup.suggested[at];
  if (!box || !got) return;
  const section = box.closest("section");
  const focused = section.contains(document.activeElement);
  const again = el("button", {
    type: "button", class: "btn small", id: "standin-setup-suggest", "data-icon": "refresh",
    onclick: () => standinSetupSuggestFor(at, true),
  }, "Suggest again");
  if (got.loading) {
    box.replaceChildren(el("p", { class: "muted small" }, ...wholeWords(at === "skills"
      ? "Finding the skills and the tools that only read for the subject…"
      : "Reading the questions asked here in the last 30 days, through Work IQ…")));
  } else if (got.error) {
    box.replaceChildren(el("p", { class: "small warn-text" }, ...wholeWords(`Couldn't suggest: ${got.error}`)), again);
  } else if (at === "subject") {
    box.replaceChildren(...standinSetupSubjectSuggested(got), again);
  } else if (at === "skills") {
    box.replaceChildren(...standinSetupSkillsSuggested(got), again);
  } else {
    box.replaceChildren(...standinSetupQuestionsSuggested(got), again);
    standinSetupFillQuestions();
  }
  if (at === "skills") standinSetupFillSkills();
  const active = document.activeElement;
  if (focused && (active === section || !section.contains(active))) (again.isConnected ? again : section).focus();
}

/// What a read of the place's recent questions did (`read`), in words, with what it left unread.
function standinSetupRead(read) {
  return [
    el("p", { class: "muted small" }, ...wholeWords(`${standinCap(read.shown)}. Nothing it read is kept.`)),
    ...read.notes.map((note) => el("p", { class: "muted small" }, ...wholeWords(`${standinCap(note)}.`))),
  ];
}

// ---------- Subject ----------

/// Subject: the suggested subject, the place's brief, which the owner edits it into, with a
/// count of its characters, and the place's topic: one the stand-in has, or a new one, made
/// with no knowledge and no sources.
function standinSetupSubject(flow) {
  const brief = standinSetupInput("standin-setup-brief", flow.brief, { rows: "3", spellcheck: "true" });
  const count = el("span", { id: "standin-setup-brief-count" });
  brief.addEventListener("input", () => standinSetupBriefCount(brief, count));
  standinSetupBriefCount(brief, count);
  const topic = el("select", { id: "standin-setup-topic" },
    el("option", { value: "", text: "A new topic" }),
    ...flow.options.topics.map((name) => el("option", { value: name, text: name })));
  const own = Array.isArray(flow.topics) && flow.topics.length === 1 ? flow.topics[0] : "";
  const now = flow.topic?.name ?? own;
  topic.value = flow.options.topics.includes(now) ? now : "";
  const made = el("div", { class: "standin-setup-new-topic", id: "standin-setup-new-topic" },
    standinSetupField(standinSetupInput("standin-setup-topic-name", "", { spellcheck: "false", maxlength: "64" }), "Name of the new topic",
      "A short name, like release-faq."),
    standinSetupField(standinSetupInput("standin-setup-about", "", { rows: "2", spellcheck: "true" }), "What it covers",
      "A sentence or two: the model picks the topic by them."));
  const showMade = () => {
    made.hidden = topic.value !== "";
  };
  topic.addEventListener("change", showMade);
  showMade();
  return [
    standinSetupSuggestedBox("Suggested subject", "From the place's name and what its questions of the last 30 days ask about most, read through Work IQ on the stand-in's daily budget."),
    standinSetupField(brief, "Brief", "Who asks here and about what, for the model to answer by: edit the suggested subject into it. It never overrides the rules.", count),
    standinSetupField(topic, "The place's topic", "It answers from this topic here. A new one has no knowledge and no sources: until it has some, it only takes messages, and the next step gives it sources."),
    made,
  ];
}

/// The count under the brief `brief`, `count`: how many characters of the most a brief has, as
/// the API counts them, and how many too many.
function standinSetupBriefCount(brief, count) {
  const max = standinSetup.flow.options.max_brief_chars;
  const length = standinBriefLength(brief.value);
  const over = length - max;
  count.className = over > 0 ? "small warn-text" : "muted small";
  count.textContent = `${length.toLocaleString("en-US")} of ${max.toLocaleString("en-US")} characters${over > 0 ? `: ${over.toLocaleString("en-US")} too many` : ""}`;
}

/// The subject suggested (`got`): the subject, what the questions ask about most, what the read
/// did, and Use in the brief.
function standinSetupSubjectSuggested(got) {
  const parts = [got.subject
    ? el("p", { class: "standin-setup-suggestion", id: "standin-setup-suggestion" }, ...wholeWords(got.subject))
    : el("p", { class: "muted small" }, ...wholeWords("Nothing to suggest: no question asked here in the last 30 days could be read."))];
  if (got.asked.length) {
    parts.push(el("ul", { class: "plain-list small", role: "list", "aria-label": "What its questions ask about most" },
      ...got.asked.map((asked) => el("li", {}, ...wholeWords(`${asked.subject}: ${asked.questions} ${asked.questions === 1 ? "question" : "questions"}`)))));
  }
  parts.push(...standinSetupRead(got.read));
  if (got.subject) {
    parts.push(el("button", {
      type: "button", class: "btn small", id: "standin-setup-use", "data-icon": "edit",
      "aria-describedby": "standin-setup-suggestion", onclick: () => standinSetupUseSubject(got.subject),
    }, "Use in the brief"));
  }
  return parts;
}

/// Puts the suggested `subject` in the brief, after what it says, for the owner to edit there.
function standinSetupUseSubject(subject) {
  const brief = $("#standin-setup-brief");
  const typed = brief.value.trim();
  brief.value = typed ? `${typed}\n${subject}` : subject;
  standinSetupBriefCount(brief, $("#standin-setup-brief-count"));
  brief.focus();
  standinWords($("#standin-setup-announce"), "The suggested subject is in the brief: edit it there.");
}

/// Subject as the step sends it: the brief, and the topic picked, or the new one's name and
/// what it covers.
function standinSetupSubjectBody() {
  const picked = $("#standin-setup-topic").value;
  const brief = $("#standin-setup-brief").value;
  if (picked) return { brief, topic: picked };
  return { brief, topic: $("#standin-setup-topic-name").value, about: $("#standin-setup-about").value };
}

// ---------- Sources ----------

/// The flow's topic, in words: its knowledge and sources, and that it only takes messages until
/// it has some.
function standinSetupTopicWords(topic) {
  if (!topic) return "The place has no topic of its own: Subject picks or makes the one its sources join.";
  const knowledge = topic.knowledge.length ? `knowledge ${topic.knowledge.join(", ")}` : "no knowledge";
  const sources = topic.sources === 1 ? "1 source" : `${topic.sources || "no"} sources`;
  const waiting = topic.only_takes_messages ? ` ${standinCap(topic.only_takes_messages)}.` : "";
  return `The topic ${topic.name}: ${knowledge}, ${sources}.${waiting}`;
}

/// Shows the flow's topic again in the step, as the agent last answered it.
function standinSetupShowTopic() {
  const node = $("#standin-setup-topic-now");
  if (node) standinWords(node, standinSetupTopicWords(standinSetup.flow.topic));
}

/// Sources: the flow's topic, then what it learns from (a file, a link, a Microsoft 365 search
/// or the place, with its window and the people whose answers count), and Add source.
function standinSetupSources(flow) {
  const kinds = standinSetupGroup("standin-setup-source-kind", "What it learns from", null,
    ...STANDIN_SETUP_SOURCES.map(([value, text]) => standinSetupRadio("standin-setup-source-kind", value, value === "file", text)));
  kinds.addEventListener("change", standinSetupShowSourceKind);
  const input = el("input", {
    type: "file", id: "standin-setup-file-input", accept: attachLimits().accept, hidden: true, tabindex: "-1",
    onchange: (e) => standinSetupPickFile(e.target),
  });
  const file = el("div", { class: "field standin-setup-kind", "data-kind": "file" },
    el("button", {
      type: "button", class: "btn small", id: "standin-setup-file", "data-icon": "add",
      "aria-describedby": "standin-setup-file-name standin-setup-file-hint standin-setup-file-error",
      onclick: () => input.click(),
    }, "Choose a file…"),
    input,
    el("p", { class: "small", id: "standin-setup-file-name", text: "No file chosen." }),
    el("span", { class: "muted small", id: "standin-setup-file-hint" }, ...wholeWords("PDF, Word (.docx), Markdown (.md) or text (.txt), up to 10 MB, kept as private knowledge.")),
    el("p", { class: "form-error field-error", id: "standin-setup-file-error", role: "alert" }));
  const part = (kind, ...nodes) => el("div", { class: "standin-setup-kind", "data-kind": kind }, ...nodes);
  const weekly = el("input", { type: "checkbox", id: "standin-setup-weekly", "aria-describedby": "standin-setup-weekly-hint standin-setup-weekly-error" });
  const days = standinSetupGroup("standin-setup-days", "How far back it reads", null,
    ...[["7", "The last 7 days"], ["30", "The last 30 days (the default)"], ["90", "The last 90 days"]]
      .map(([value, text]) => standinSetupRadio("standin-setup-days", value, value === "30", text)));
  return [
    el("p", { class: "small", id: "standin-setup-topic-now" }, ...wholeWords(standinSetupTopicWords(flow.topic))),
    kinds,
    file,
    part("link", standinSetupField(standinSetupInput("standin-setup-link", "", { inputmode: "url", spellcheck: "false" }), "Link",
      "A web page or a GitHub file, like https://github.com/contoso/app/blob/main/docs/release.md, read now.")),
    part("search", standinSetupField(standinSetupInput("standin-setup-query", "", { maxlength: "1000" }), "Search",
      "In your own words, as you would ask Microsoft 365 Copilot. What it finds keeps its sensitivity labels.")),
    el("div", { class: "field standin-setup-kind", "data-kind": "link search" },
      el("label", { class: "check" }, weekly, el("span", { text: "Read it again each week" })),
      el("span", { class: "muted small", id: "standin-setup-weekly-hint" }, ...wholeWords("While the stand-in is on. A search counts on the stand-in's Work IQ budget.")),
      el("p", { class: "form-error field-error", id: "standin-setup-weekly-error", role: "alert" })),
    part("learn",
      el("p", { class: "muted small" }, ...wholeWords("It reads the place through Work IQ, keeping half of the stand-in's daily budget for answering, and drafts an FAQ entry from each question you, or the people you name, answered there. You review the drafts under Learn from this place.")),
      days,
      standinSetupField(standinSetupInput("standin-setup-experts", "", { spellcheck: "false" }),
        ["People whose answers count ", el("span", { class: "muted", text: "(optional)" })],
        "Besides you: email addresses or Teams user IDs, separated by commas, at most 20.")),
    el("div", { class: "standin-setup-add" },
      el("button", { type: "button", class: "btn", id: "standin-setup-add", "data-icon": "add", onclick: () => standinSetupAddSource() }, "Add source"),
      el("span", { class: "muted small", id: "standin-setup-add-hint" }, ...wholeWords("Adds it and stays here, to add another. Save and continue adds what you filled in, then goes on.")))
  ];
}

/// Shows the fields of the kind of source picked, and names Add for it.
function standinSetupShowSourceKind() {
  const kind = standinChecked("standin-setup-source-kind") ?? "file";
  for (const node of document.querySelectorAll("#standin-setup-body .standin-setup-kind")) {
    node.hidden = !node.dataset.kind.split(" ").includes(kind);
  }
  const add = $("#standin-setup-add");
  if (!add) return;
  const learn = kind === "learn";
  add.textContent = learn ? "Start learning" : "Add source";
  add.setAttribute("data-icon", learn ? "run" : "add");
}

/// Keeps the file picked for a source, read as the sources routes take it; one too big is
/// refused next to Choose a file.
async function standinSetupPickFile(input) {
  const [picked] = [...(input.files ?? [])];
  input.value = "";
  if (!picked) return;
  $("#standin-setup-file-error").textContent = "";
  try {
    standinSetup.file = await standinSourceFile(picked);
  } catch (err) {
    standinSetup.file = null;
    $("#standin-setup-file-error").textContent = err.message;
    $("#standin-setup-file").focus();
    return;
  }
  standinWords($("#standin-setup-file-name"), `${picked.name} chosen.`);
}

/// What Sources sends for the kind picked: the file chosen, the link or the search typed, with
/// whether it is read again each week, or learning from the place. Nothing for a source not
/// filled in, unless `given` (Add source), which the server then refuses in its words.
function standinSetupSourceBody(given) {
  const kind = standinChecked("standin-setup-source-kind") ?? "file";
  const weekly = $("#standin-setup-weekly").checked;
  if (kind === "learn") {
    return { learn: { days: Number(standinChecked("standin-setup-days") ?? 30), experts: standinSplit($("#standin-setup-experts").value) } };
  }
  if (kind === "file") return standinSetup.file ? { source: { file: standinSetup.file } } : {};
  if (kind === "link") {
    const link = $("#standin-setup-link").value;
    return link.trim() || given ? { source: { link, weekly } } : {};
  }
  const query = $("#standin-setup-query").value;
  return query.trim() || given ? { source: { search: { query }, weekly } } : {};
}

/// Empties what Sources had filled in, once it was added.
function standinSetupResetSource() {
  standinSetup.file = null;
  for (const id of ["#standin-setup-link", "#standin-setup-query", "#standin-setup-experts"]) $(id).value = "";
  $("#standin-setup-weekly").checked = false;
  $("#standin-setup-file-name").textContent = "No file chosen.";
}

/// What a saved Sources step added, in words, from the agent's answer.
function standinSetupAddedWords(answer) {
  if (answer.sources?.added) return `${standinSourceName(answer.sources.added)} added to ${answer.sources.topic}.`;
  if (answer.learning?.run) return `Learning from ${answer.learning.run.name}: review its drafts under Learn from this place.`;
  return "";
}

/// Add source: adds what Sources has filled in to the flow's topic, or starts learning from the
/// place, staying at the step; with no file chosen, it opens the file picker.
async function standinSetupAddSource() {
  if ((standinChecked("standin-setup-source-kind") ?? "file") === "file" && !standinSetup.file) {
    $("#standin-setup-file-input").click();
    return undefined;
  }
  const answer = await standinSetupSave("sources", { ...standinSetupSourceBody(true), next: false }, $("#standin-setup-add"), "Adding…");
  if (!answer) return undefined;
  standinSetupResetSource();
  standinWords($("#standin-setup-announce"), standinSetupAddedWords(answer));
  return standinSetupShow(answer);
}

// ---------- Skills and read-only tools ----------

/// Skills and read-only tools: the skills and the tools that only read, those of the flow's
/// topic and those suggested for the subject ticked, under what they were suggested for.
function standinSetupSkills(flow) {
  return [
    standinSetupSuggestedBox("Suggested for the subject", flow.topic
      ? `The profile's skills and the MCP tools whose servers say they only read, that share words with the place's brief and the topic ${flow.topic.name}. A tool that can change anything is never offered.`
      : "Subject picks or makes the place's topic, which this step changes."),
    standinSetupGroup("standin-setup-skills", "Skills", "Ticked ones are saved to the topic, as the Topics tab saves them.",
      el("div", { class: "share-checks", id: "standin-setup-skills-list" })),
    standinSetupGroup("standin-setup-tools", "Tools that only read", "Each is checked again with its server when saved: one that can change things is refused.",
      el("div", { class: "share-checks", id: "standin-setup-tools-list" })),
  ];
}

/// What the suggestions for the skills (`got`) say above them: the subject's words, and the MCP
/// servers that didn't list their tools.
function standinSetupSkillsSuggested(got) {
  return [
    el("p", { class: "small" }, ...wholeWords(got.words.length ? `The subject's words: ${got.words.join(", ")}.` : "The subject has no words to match yet: give the place a brief in Subject.")),
    ...got.unlisted.map((server) => el("p", { class: "small warn-text" }, ...wholeWords(`${server.server} didn't list its tools: ${server.why}`))),
  ];
}

/// A checkbox of the skills or the tools: `name`, the words it shares with the subject and what
/// it does.
function standinSetupPick(cls, value, checked, name, fit, attrs = {}) {
  const words = fit?.words?.length ? ` Shares ${fit.words.join(", ")}.` : "";
  return el("label", { class: "check" },
    el("input", { type: "checkbox", class: cls, value, checked, ...attrs }),
    el("span", {}, ...wholeWords(name),
      words || fit?.description ? el("span", { class: "muted small" }, ...wholeWords(`${words}${fit?.description ? ` ${fit.description}` : ""}`)) : null));
}

/// Fills the skills and the tools: the topic's and those suggested, ticked unless unticked.
function standinSetupFillSkills() {
  const flow = standinSetup.flow;
  const got = standinSetup.suggested.skills;
  const shown = got?.loading ? got.was : got;
  const fits = shown && !shown.error ? shown : null;
  const was = (sel) => new Map([...document.querySelectorAll(sel)].map((box) => [`${box.dataset.server ?? ""} ${box.value}`, box.checked]));
  const skillsWere = was("#standin-setup-skills-list input");
  const skills = new Map((flow.topic?.skills ?? []).map((name) => [name, null]));
  for (const skill of fits?.skills ?? []) skills.set(skill.name, skill);
  $("#standin-setup-skills-list").replaceChildren(...(skills.size
    ? [...skills].map(([name, fit]) => standinSetupPick("standin-setup-skill", name, skillsWere.get(` ${name}`) ?? true, name, fit))
    : [el("p", { class: "muted small", text: "No skill for the subject." })]));
  const toolsWere = was("#standin-setup-tools-list input");
  const tools = new Map();
  for (const [server, names] of Object.entries(flow.topic?.mcp ?? {})) for (const tool of names) tools.set(`${server} ${tool}`, { server, tool });
  for (const tool of fits?.tools ?? []) tools.set(`${tool.server} ${tool.tool}`, tool);
  $("#standin-setup-tools-list").replaceChildren(...(tools.size
    ? [...tools].map(([key, tool]) => standinSetupPick("standin-setup-tool", tool.tool, toolsWere.get(key) ?? true,
      `${tool.tool} (${tool.server})`, tool, { "data-server": tool.server }))
    : [el("p", { class: "muted small", text: "No tool that only reads for the subject." })]));
}

/// Skills and read-only tools as the step sends them: the skills ticked, and the tools ticked
/// by their servers.
function standinSetupSkillsBody() {
  const skills = [...document.querySelectorAll("#standin-setup-skills-list input")].filter((box) => box.checked).map((box) => box.value);
  const mcp = {};
  for (const box of document.querySelectorAll("#standin-setup-tools-list input")) {
    if (box.checked) (mcp[box.dataset.server] ??= []).push(box.value);
  }
  return { skills, mcp };
}

// ---------- Rules ----------

/// Rules: the mode, when it answers and off-subject questions in the place, as Where it listens
/// sets them, the escalation contact, as Who and limits sets it, and the topic's expert.
function standinSetupRules(flow) {
  const rules = flow.rules;
  const options = standinState.info?.listening?.options ?? {};
  const listed = (given, words) => (given ?? Object.keys(words).map((id) => ({ id, shown: words[id] })))
    .map((o) => el("option", { value: o.id, text: words[o.id] ?? o.shown }));
  const mode = el("select", { id: "standin-setup-mode" }, ...listed(options.mode, STANDIN_LISTEN_MODES));
  mode.value = rules.mode;
  const when = el("select", { id: "standin-setup-when" }, ...listed(options.when, STANDIN_LISTEN_WHEN));
  when.value = rules.when;
  const off = el("select", { id: "standin-setup-off-subject" }, ...listed(options.off_subject, STANDIN_OFF_SUBJECT));
  standinSetup.offPicked = rules.off_subject ?? null;
  const sync = () => {
    when.disabled = mode.value === "off";
    const fallback = standinOffSubjectDefault(mode.value);
    for (const o of off.querySelectorAll("option")) {
      const words = STANDIN_OFF_SUBJECT[o.value] ?? o.value;
      o.textContent = o.value === fallback ? `${words} (default for its mode)` : words;
    }
    off.value = standinSetup.offPicked ?? fallback;
  };
  sync();
  mode.addEventListener("change", sync);
  off.addEventListener("change", () => {
    standinSetup.offPicked = off.value;
  });
  const optional = (label) => [label, " ", el("span", { class: "muted", text: "(optional)" })];
  return [
    standinSetupField(mode, "Mode", "When I'm mentioned: it answers a Teams @mention of you, or a message that names you. Any question to the group: it also answers a question that mentions no one, labeled AI."),
    standinSetupField(when, "When it answers", "While you're away, or always, still labeled AI."),
    standinSetupField(off, "Off-subject questions", "When none of its topics here covers a question. Stay quiet: no reply, and it isn't queued. A question that mentions you always gets a message taken."),
    standinSetupField(standinSetupInput("standin-setup-esc-name", rules.escalation?.name), optional("Who to contact for urgent issues"),
      "The take-a-message reply names them, wherever it answers, as Who and limits sets it. Leave it empty for no one."),
    standinSetupField(standinSetupInput("standin-setup-esc-user", rules.escalation?.teams_user, { spellcheck: "false" }), optional("Their Teams user ID"), null),
    flow.topic ? standinSetupField(standinSetupInput("standin-setup-expert", rules.expert, { maxlength: "100" }), optional(`Who knows ${flow.topic.name}`),
      "A person's name, like Megan Bowen. When the topic answers only part of a question, the reply names them for the rest. Empty: your escalation contact.") : null,
  ];
}

/// Rules as the step sends them: each setting, the off-subject one only once picked, and the
/// escalation contact as typed (null to clear the one saved).
function standinSetupRulesBody() {
  const rules = standinSetup.flow.rules;
  const name = $("#standin-setup-esc-name").value;
  const user = $("#standin-setup-esc-user").value;
  const body = { mode: $("#standin-setup-mode").value, when: $("#standin-setup-when").value };
  if (standinSetup.offPicked !== (rules.off_subject ?? null)) body.off_subject = standinSetup.offPicked;
  if (name.trim()) body.escalation = { name, teams_user: user.trim() ? user : null };
  else if (rules.escalation) body.escalation = null;
  const expert = $("#standin-setup-expert");
  if (expert) body.expert = expert.value;
  return body;
}

// ---------- Try it ----------

/// Try it: who asks, then the questions to try, those suggested from the place's recent ones
/// filled in, then how each went once judged.
function standinSetupTry(flow) {
  const max = flow.options.max_try_questions;
  const asker = standinSetupInput("standin-setup-asker", $("#standin-try-asker")?.value ?? "");
  const questions = Array.from({ length: max }, (_, i) => {
    const input = standinSetupInput(`standin-setup-question-${i}`, "", { class: "standin-setup-question" });
    input.addEventListener("input", () => {
      input.dataset.typed = "true";
    });
    return standinSetupField(input, `Question ${i + 1}`, null);
  });
  const group = standinSetupGroup("standin-setup-questions", "Questions to try",
    `Up to ${max}, each judged as Try it judges one asked in ${flow.name}, all at once: nothing is kept or sent. Empty ones are left out.`,
    ...questions);
  // A change once they were tried tries them again.
  const changed = () => {
    if (!standinSetup.tried) return;
    standinSetup.tried = null;
    standinSetupSubmitShown();
  };
  group.addEventListener("input", changed);
  asker.addEventListener("input", changed);
  return [
    standinSetupSuggestedBox("Suggested questions", "Five of the questions asked here in the last 30 days, read through Work IQ on the stand-in's daily budget."),
    standinSetupField(asker, "Who asks", "A name and an address, like Bob Jones <bob@contoso.com>. Someone outside your organization gets a message taken."),
    group,
    el("section", { class: "standin-setup-tried", id: "standin-setup-tried", "aria-labelledby": "standin-setup-tried-h", hidden: true }),
  ];
}

/// The questions suggested (`got`): how many, and what the read did.
function standinSetupQuestionsSuggested(got) {
  const n = got.questions.length;
  return [
    el("p", { class: "small" }, ...wholeWords(n ? `${n} ${n === 1 ? "question" : "questions"} filled in below.` : "No question asked here could be read: type some below.")),
    ...standinSetupRead(got.read),
  ];
}

/// Puts the suggested questions in the boxes not typed in, in order.
function standinSetupFillQuestions() {
  const got = standinSetup.suggested["try-it"];
  if (!got?.questions) return;
  const free = [...document.querySelectorAll("#standin-setup-questions input")].filter((input) => input.dataset.typed !== "true");
  const typed = new Set([...document.querySelectorAll("#standin-setup-questions input")]
    .filter((input) => input.dataset.typed === "true").map((input) => input.value.trim()));
  const left = got.questions.filter((question) => !typed.has(question.trim()));
  free.forEach((input, i) => {
    input.value = left[i] ?? "";
  });
}

/// Try it as the step sends it: who asks and the questions typed, keeping which box each came
/// from for a refusal that names one.
function standinSetupTryBody() {
  const filled = [...document.querySelectorAll("#standin-setup-questions input")].filter((input) => input.value.trim());
  standinSetup.sent = filled.map((input) => input.id);
  return { asker: $("#standin-setup-asker").value, questions: filled.map((input) => input.value), next: false };
}

/// How each question tried went (`tried`, as the agent judged them), with how many got each
/// decision (`judged`).
function renderStandinSetupTried(tried, judged) {
  const counts = Object.entries(judged).map(([decision, n]) => `${STANDIN_DECISIONS[decision]?.[0] ?? decision}: ${n}`);
  const section = $("#standin-setup-tried");
  section.hidden = false;
  section.replaceChildren(
    el("h4", { id: "standin-setup-tried-h", text: "How each question went" }),
    el("p", { class: "small" }, ...wholeWords(`${counts.join("; ")}.`)),
    el("ol", { class: "plain-list standin-setup-trials", role: "list", "aria-labelledby": "standin-setup-tried-h" },
      ...tried.map((trial) => {
        const [word, cls] = STANDIN_DECISIONS[trial.decision] ?? [trial.decision, "badge neutral"];
        return el("li", { class: "standin-setup-trial" },
          el("p", { class: "standin-setup-asked" }, ...wholeWords(trial.question)),
          el("p", { class: "small" }, el("span", { class: cls, text: word }), " ", ...wholeWords(trial.reason)),
          trial.reply ? standinReplyShown(trial) : el("p", { class: "muted small", text: "Nothing: the asker gets no reply." }));
      })));
  return counts;
}

// ---------- Practice, then go live ----------

/// The place the flow sets up, as Where it listens last read it saved, with its score.
function standinSetupSaved() {
  const listening = standinState.info?.listening;
  if (!listening) return null;
  for (const kind of STANDIN_LISTED_KINDS) {
    const found = listening[kind].find((place) => {
      const asked = standinLearnPlace(kind, place);
      return asked && standinPlaceKey(asked) === standinSetup.key;
    });
    if (found) return found;
  }
  return null;
}

/// Practice, then go live: the place's status, with its score and what it needs to go live.
function standinSetupGoLive(flow) {
  const saved = standinSetupSaved();
  return [
    standinSetupGroup("standin-setup-place-status", `Status in ${flow.name}`, saved ? standinStatusHint(saved) : null,
      ...STANDIN_SETUP_STATUS.map(([value, text, about]) => standinSetupRadio("standin-setup-place-status", value,
        value === (flow.status ?? "practice"), `${text}: ${about}`))),
  ];
}

// ---------- finished ----------

/// The flow once finished: what became of each step, and where to change each setting later.
function standinSetupFinished(flow) {
  return [
    el("p", {}, ...wholeWords(`Answering in ${flow.name} is set up. Change any of it later in the Stand-in dialog's tabs, or set it up again from its row in Places.`)),
    el("ul", { class: "plain-list small", role: "list", "aria-label": "What became of each step" },
      ...flow.steps.map((step) => el("li", {}, ...wholeWords(`${step.shown}: ${step.state ?? "not done"}`)))),
  ];
}

// ---------- saving ----------

/// Sends the step `step` with `body`, for the flow's place, `button` saying `busy` meanwhile:
/// the flow as the agent answers it; none when refused, the refusal shown next to the field it
/// names in the server's words, keeping what was typed, or for an earlier opening.
async function standinSetupSave(step, body, button, busy, path = `/api/standin/setup/${step}`) {
  if (buttonBusy(button)) return null;
  const form = $("#standin-setup-form");
  standinClearErrors(form);
  $("#standin-setup-error").textContent = "";
  const opening = standinSetup.opening;
  const skip = $("#standin-setup-skip");
  // Skip is held while the step sends, keeping its focus (#2670).
  const release = standinHoldButtons(skip === button ? [] : [skip]);
  let answer;
  try {
    answer = await standinBusy(button, busy, () =>
      api(path, { method: "POST", body: JSON.stringify({ place: standinSetup.asked, ...body }) }));
  } catch (err) {
    if (opening === standinSetup.opening) standinShowError(form, err, "#standin-setup-error", standinSetupFields(step));
    return null;
  } finally {
    release();
  }
  return opening === standinSetup.opening ? answer : null;
}

/// The main button: saves the step shown with what it says and goes on (Try it tries its
/// questions and stays, then Continue goes on); Done closes the flow once finished.
async function standinSetupSubmit() {
  const at = standinSetup.shown;
  const button = $("#standin-setup-submit");
  if (at === "finished") {
    $("#standin-setup-dialog").close();
    return;
  }
  if (at === "try-it" && standinSetup.tried) {
    await standinSetupSkip(button, "Continuing…");
    return;
  }
  const body = {
    subject: standinSetupSubjectBody, sources: () => standinSetupSourceBody(false), skills: standinSetupSkillsBody,
    rules: standinSetupRulesBody, "try-it": standinSetupTryBody,
    "go-live": () => ({ status: standinChecked("standin-setup-place-status") ?? "practice" }),
  }[at]();
  const answer = await standinSetupSave(at, body, button, at === "try-it" ? "Trying…" : "Saving…");
  if (!answer) return;
  if (at === "try-it") {
    standinSetup.flow = answer;
    standinSetupDrawProgress();
    renderStandinSetupSteps();
    standinSetup.tried = answer.tried;
    const counts = renderStandinSetupTried(answer.tried, answer.judged);
    standinSetupSubmitShown();
    standinWords($("#standin-setup-announce"), `Tried ${answer.tried.length} ${answer.tried.length === 1 ? "question" : "questions"}: ${counts.join("; ")}. Continue goes on.`);
    return;
  }
  if (at === "sources") standinSetupResetSource();
  await standinSetupShow(answer);
  const added = at === "sources" ? standinSetupAddedWords(answer) : "";
  if (added) standinWords($("#standin-setup-announce"), `${added} ${$("#standin-setup-announce").textContent}`);
}

/// Skip, or Try it's Continue (`button` saying `busy`): leaves what the step shown sets as it
/// is, and goes on to the next step. A step saved before stays saved.
async function standinSetupSkip(button = $("#standin-setup-skip"), busy = "Skipping…") {
  const at = standinSetup.shown;
  if (!at || at === "finished") return;
  const answer = await standinSetupSave(at, {}, button, busy, `/api/standin/setup/${at}/skip`);
  if (answer) await standinSetupShow(answer);
}

/// Gives the saved place the flow is in where the flow last said it is, so its row is drawn
/// with that note before the focus goes back to it, not only once the stand-in is read again
/// (#2778). Whether it found the place.
function standinSetupKeepProgress() {
  const flow = standinSetup.flow;
  if (!flow || typeof flow.shown !== "string" || !standinState.info) return false;
  for (const kind of STANDIN_LISTED_KINDS) {
    const saved = standinState.info.listening[kind].find((place) => {
      const asked = standinLearnPlace(kind, place);
      return asked && standinPlaceKey(asked) === standinSetup.key;
    });
    if (saved) {
      saved.setup = { ...saved.setup, step: flow.step, finished: flow.finished, shown: flow.shown };
      return true;
    }
  }
  return false;
}

/// Each time the flow moves, its place's row says where the flow is, in place: the browser gives
/// the focus back to the row's button as the flow closes, by any way (Done, Cancel, Escape),
/// before the flow's close event, so the button must already be the one that opened the flow
/// and say where it is then (#2778).
function standinSetupDrawProgress() {
  if (!standinSetupKeepProgress()) return;
  const button = standinSetupButton(standinSetup.key);
  if (!button) return;
  for (const kind of STANDIN_LISTED_KINDS) {
    const place = standinState.listening[kind].find((listed) => {
      const asked = standinLearnPlace(kind, listed);
      return asked && standinPlaceKey(asked) === standinSetup.key;
    });
    if (!place) continue;
    const fresh = standinSetupRow(kind, place, standinPlaceName(kind, place));
    for (const name of ["aria-label", "aria-describedby", "data-icon"]) button.setAttribute(name, fresh.control.getAttribute(name));
    button.textContent = fresh.control.textContent;
    const note = button.closest("li.standin-entry")?.querySelector(".standin-setup-progress");
    if (note) note.replaceWith(fresh.note);
    else button.closest(".standin-place-row")?.after(fresh.note);
    return;
  }
}

/// Once the flow closes: focus goes back to its place's row, which says where the flow is
/// (standinSetupDrawProgress), and the Stand-in dialog reads the stand-in again, for what the
/// flow saved (the place's brief, topics and progress, a topic it made, the escalation
/// contact). Who and limits keeps what it had typed and not saved.
async function standinSetupClosed() {
  standinSetup.opening += 1;
  const key = standinSetup.key;
  standinSetupButton(key)?.focus({ preventScroll: true });
  if (!$("#standin-dialog").open || !standinState.info) return;
  const rulesKept = Object.keys(standinRulesChanges()).length > 0;
  try {
    standinState.info = await api("/api/standin");
  } catch (err) {
    $("#standin-listening-error").textContent = `Couldn't read the stand-in again: ${err.message}`;
    return;
  }
  renderStandin();
  standinFillListening();
  if (!rulesKept) standinFillRules();
  standinShowUnsaved();
  (standinSetupButton(key) ?? $("#standin-listened-list")).focus();
}

// ---------- wiring ----------
(function initStandinSetup() {
  const dialog = $("#standin-setup-dialog");
  if (!dialog) return;
  onDialogReady("#standin-setup-dialog", () => {
    $("#standin-setup-cancel").addEventListener("click", () => dialog.close());
    $("#standin-setup-skip").addEventListener("click", () => standinSetupSkip());
    $("#standin-setup-form").addEventListener("submit", (e) => {
      e.preventDefault();
      return standinSetupSubmit();
    });
    dialog.addEventListener("close", () => {
      standinSetup.closing = standinSetupClosed();
      return standinSetup.closing;
    });
  });
})();
