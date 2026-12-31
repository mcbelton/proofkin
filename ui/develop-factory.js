// The Lead's agent suggestions (#3047): Suggest an agent for this work asks the Factory which of
// your agents fits the work your latest message describes, by the Factory's reuse rules (#3046).
// Its card in the conversation shows the one release picked, with what it covers and why, with
// Use… (which asks first) and Dismiss; or, when several fit or none wholly, the candidates
// ranked with their gaps, each usable one with its own Use…, and Create draft…; or, when none
// fits, a new agent prefilled from your words, with Create draft…, whose dialog asks for its
// name before creating it. Once answered, the card says what you chose or created, with a link
// to it in the Factory. Nothing here grants access, releases or deploys anything, and the
// suggestion stays out of the session's messages and the lead's turns.

/** What the page is doing with suggestions: the session asked for one (`suggesting`) and why
 * that failed (`error`, `errorFor` the session); the suggestion whose answer is on its way
 * (`busy`: { id, action, agent }); each card's error, and what using or drafting it answered
 * (the plan step, the draft's problems), by suggestion id. */
const developFactoryState = {
  suggesting: false,
  error: "",
  errorFor: null,
  busy: null,
  errors: new Map(),
  results: new Map(),
  // The suggestion the draft dialog creates.
  drafting: null,
};

function initDevelopFactory() {
  $("#develop-factory-suggest").addEventListener("click", developFactorySuggest);
  onDialogReady("#develop-factory-dialog", () => {
    $("#develop-factory-form").addEventListener("submit", developFactoryCreate);
    $("#develop-factory-cancel").addEventListener("click", () => $("#develop-factory-dialog").close());
    $("#develop-factory-name").addEventListener("input", () => {
      $("#develop-factory-name").removeAttribute("aria-invalid");
    });
  });
}

/** The session's own path for its suggestions. */
function developFactoryPath(session, action = "") {
  return `/api/develop/sessions/${encodeURIComponent(session.id)}/factory${action ? `/${action}` : ""}`;
}

/** Shows `session`, as an answer gave it, if it is still the one open; else keeps it listed. */
function developFactoryShow(session) {
  if (developState.open?.id === session.id) developShow(session);
  else developRemember(session);
}

/** Suggest an agent for this work: shown on an open session at hand with your message to match. */
function renderDevelopFactory() {
  const session = developState.open;
  const box = $("#develop-factory");
  if (!box) return;
  const said = (session?.messages ?? []).some((m) => m.role === "owner" && (m.text ?? "").trim());
  box.hidden = !session || Boolean(session.archived_ms) || !said;
  const error = developFactoryState.errorFor === (session?.id ?? null) ? developFactoryState.error : "";
  developSetText($("#develop-factory-error"), error);
}

/** Asks the Factory for the agent that fits the open session's work, from your latest message. */
async function developFactorySuggest() {
  const session = developState.open;
  const button = $("#develop-factory-suggest");
  if (!session || developFactoryState.suggesting) return;
  developFactoryState.suggesting = true;
  developFactoryState.error = "";
  developFactoryState.errorFor = session.id;
  $("#develop-factory-error").textContent = "";
  const restore = markBusy(button, "Looking for an agent…");
  try {
    const answer = await api(developFactoryPath(session), { method: "POST", body: JSON.stringify({}) });
    developFactoryShow(answer);
    const id = answer.factory?.suggestion?.id;
    if (developState.open?.id === session.id && id) $(`#${developFactoryHead(id)}-h`)?.focus();
  } catch (err) {
    developFactoryState.error = `Couldn't suggest an agent: ${err.message}`;
    developFactoryState.errorFor = session.id;
    if (developState.open?.id === session.id) $("#develop-factory-error").textContent = developFactoryState.error;
  } finally {
    developFactoryState.suggesting = false;
    restore();
  }
}

/** The id its card's parts are named by. */
function developFactoryHead(id) {
  return `develop-factory-${String(id).replace(/[^\w-]/g, "_")}`;
}

/** The open session's suggestion card's key in the conversation, or null without one. */
function developFactoryKey(session) {
  const id = session?.factory?.suggestion?.id;
  return id ? `factory:${id}` : null;
}

/** The new agent an offer prefills: a draft offer's own, or a choice's. */
function developFactoryDraftOf(offer) {
  return offer.kind === "draft" ? offer : (offer.draft ?? {});
}

/** The open session's suggestion card as an item of the conversation's keyed list
 * (renderDevelopFeed, #3184): its key, and its place among the messages, oldest first: the
 * index of the first message newer than it (messages.length when none is). Null with no card. */
function developFactoryPlace(session) {
  const key = developFactoryKey(session);
  if (!key) return null;
  const messages = session.messages ?? [];
  const before = messages.findIndex((m) => (m.at_ms ?? 0) > session.factory.suggestion.at_ms);
  return { key, before: before >= 0 ? before : messages.length };
}

/** The open session's suggestion card: `old`, the card drawn before, while neither it nor what
 * the page is doing with it changed; else a new one, which the keyed list puts in its place
 * and moves the focus into, to the control of the same data-focus. */
function developFactoryNode(session, old) {
  const key = developFactoryKey(session);
  const suggestion = session.factory.suggestion;
  const id = suggestion.id;
  const busy = developFactoryState.busy?.id === id ? developFactoryState.busy : null;
  // Any suggestion's answer on its way holds this card's buttons too.
  const going = Boolean(developFactoryState.busy);
  const drawnFrom = JSON.stringify([suggestion, busy, going, developFactoryState.errors.get(id) ?? "",
    developFactoryState.results.get(id) ?? null]);
  if (old && developState.drawn.get(key) === drawnFrom) return old;
  developState.drawn.set(key, drawnFrom);
  return el("div", { class: "develop-factory-item" }, developFactoryCard(suggestion));
}

/** A fact of a card: its term and what it says. */
function developFactoryFact(term, ...said) {
  return [el("dt", { text: term }), el("dd", {}, ...said)];
}

/** A list of `items`, each a line of text. */
function developFactoryList(items) {
  return el("ul", { class: "develop-resume-steps" }, ...items.map((text) => el("li", { text })));
}

/** The card of `suggestion`: what it offers and, waiting for you, its buttons; once answered,
 * what you chose or created, with a link to it in the Factory. */
function developFactoryCard(suggestion) {
  const head = developFactoryHead(suggestion.id);
  const offer = suggestion.offer ?? {};
  const outcome = suggestion.outcome ?? { state: "shown" };
  const state = outcome.state === "dismissed" ? " rejected" : outcome.state === "shown" ? "" : " approved";
  const shown = {
    agent: "A Factory agent fits this work",
    choice: "Factory agents may fit this work: choose one",
    draft: "No Factory agent fits this work",
  }[offer.kind] ?? "A Factory suggestion";
  const title = {
    shown,
    used: `You chose ${outcome.agent ?? offer.agent} ${outcome.version ?? offer.version} for this work`,
    drafted: `You created draft ${outcome.name ?? developFactoryDraftOf(offer).name}`,
    dismissed: "You dismissed this suggestion",
  }[outcome.state] ?? "A Factory suggestion";
  const card = el("div", { class: `develop-approval develop-factory-card${state}`, role: "group", "aria-labelledby": `${head}-h` },
    el("h3", { id: `${head}-h`, tabindex: "-1", text: title }),
    el("p", { class: "muted small" }, "Suggested by your Factory · ", el("time", { text: stamp(suggestion.at_ms) })));
  if (outcome.state !== "shown") {
    card.append(...developFactoryAnswered(suggestion, head));
    return card;
  }
  const busy = developFactoryState.busy?.id === suggestion.id ? developFactoryState.busy : null;
  const going = Boolean(developFactoryState.busy);
  card.append(...developFactoryOffer(suggestion, busy, going));
  const error = el("p", { class: "form-error", id: `${head}-error`, role: "alert", text: developFactoryState.errors.get(suggestion.id) ?? "" });
  const dismiss = el("button", {
    type: "button", class: "btn small", "data-focus": "dismiss", "data-icon": "reject",
    "aria-describedby": `${head}-h`, ...drawnBusy(going),
  }, busy?.action === "dismiss" ? "Dismissing…" : "Dismiss");
  dismiss.addEventListener("click", () => developFactoryAnswer(suggestion, "dismiss"));
  const actions = [dismiss];
  if (offer.kind === "agent") {
    actions.push(developFactoryUseButton(suggestion, offer, busy, going, "btn small primary"));
  } else {
    const create = el("button", {
      type: "button", class: `btn small${offer.kind === "draft" ? " primary" : ""}`, "data-focus": "draft",
      "data-icon": "sparkle", ...drawnBusy(going),
    }, busy?.action === "draft" ? "Creating…" : "Create draft…");
    create.addEventListener("click", () => developFactoryDraft(suggestion, create));
    actions.push(create);
  }
  const hint = {
    agent: "Using it records your choice and gives you the plan step that runs it. It grants no access, and releases or deploys nothing.",
    choice: "None was picked, as not exactly one agent covers all of it. Use one that may be used, or create a draft instead. Nothing grants access, releases or deploys anything.",
    draft: "Creating it makes a draft in your Factory, with read-only access: you check and evaluate it before it works. Nothing is released or deployed.",
  }[offer.kind] ?? "";
  card.append(
    el("p", { class: "muted small", id: `${head}-hint`, text: hint }),
    error,
    el("div", { class: "develop-actions" }, ...actions));
  return card;
}

/** Use… for agent `fit` of `suggestion`, busy while its answer is on its way. */
function developFactoryUseButton(suggestion, fit, busy, going, className = "btn small") {
  const using = busy?.action === "use" && busy.agent === fit.agent;
  const button = el("button", {
    type: "button", class: className, "data-focus": `use:${fit.agent}`, "data-icon": "approve", ...drawnBusy(going),
  }, using ? "Using…" : `Use ${fit.agent} ${fit.version}…`);
  button.addEventListener("click", () => developFactoryAnswer(suggestion, "use", fit));
  return button;
}

/** What an agent covers of your goal, what it doesn't and what stands before its use. */
function developFactoryFitFacts(fit) {
  const covered = (fit.covered ?? []).map((c) =>
    `${c.need}: ${c.by}${c.pass_rate != null ? ` (${c.pass_rate}% of its runs passed)` : ""}`);
  const gaps = (fit.gaps ?? []).map((g) => `${g.need}: ${g.why}`);
  return [
    ...(fit.purpose ? developFactoryFact("What it is for", fit.purpose) : []),
    ...developFactoryFact("Why it fits", fit.why ?? ""),
    ...(covered.length ? developFactoryFact("What it covers", developFactoryList(covered)) : []),
    ...(gaps.length ? developFactoryFact("What it doesn't cover", developFactoryList(gaps)) : []),
    ...(fit.notes?.length ? developFactoryFact("Before it can be used", developFactoryList(fit.notes)) : []),
  ];
}

/** What a waiting suggestion offers: the agent picked, the candidates to choose from, or a new
 * agent's draft. */
function developFactoryOffer(suggestion, busy, going) {
  const offer = suggestion.offer ?? {};
  const agentName = (fit) => (fit.title && fit.title !== fit.agent ? `${fit.title} (${fit.agent})` : fit.agent);
  if (offer.kind === "agent") {
    return [
      el("dl", { class: "develop-facts" },
        ...developFactoryFact("Agent", agentName(offer)),
        ...developFactoryFact("Release", offer.version),
        ...developFactoryFitFacts(offer)),
    ];
  }
  const draft = developFactoryDraftOf(offer);
  const requirements = (draft.requirements ?? []).map((r) => (r.id ? `${r.id}: ${r.text}` : r.text));
  const drafted = [
    el("dl", { class: "develop-facts" },
      ...developFactoryFact("Name", draft.name ?? ""),
      ...(draft.purpose ? developFactoryFact("What it is for", draft.purpose) : []),
      ...(requirements.length ? developFactoryFact("What it must do", developFactoryList(requirements)) : [])),
  ];
  if (offer.kind !== "choice") {
    return [el("p", { text: "Draft a new agent from your words instead: its name, what it is for and what it must do, which you can change in the Factory." }), ...drafted];
  }
  const candidates = (offer.agents ?? []).map((fit) => {
    const id = `${developFactoryHead(suggestion.id)}-${String(fit.agent).replace(/[^\w-]/g, "_")}`;
    return el("li", { class: "develop-factory-candidate" },
      el("h4", { id, text: `${agentName(fit)} ${fit.version}` }),
      el("dl", { class: "develop-facts" }, ...developFactoryFitFacts(fit)),
      fit.usable ? el("div", { class: "develop-actions" }, developFactoryUseButton(suggestion, fit, busy, going)) : null);
  });
  return [
    el("ul", { class: "develop-factory-candidates" }, ...candidates),
    el("p", { text: "Or draft a new agent from your words: its name, what it is for and what it must do, which you can change in the Factory." }),
    ...drafted,
  ];
}

/** What came of an answered suggestion: the release you chose with its plan step, the draft you
 * created with what is left to write, each with Open in the Factory; or that you dismissed it. */
function developFactoryAnswered(suggestion, head) {
  const offer = suggestion.offer ?? {};
  const outcome = suggestion.outcome;
  const when = outcome.at_ms ? [" · ", el("time", { text: stamp(outcome.at_ms) })] : [];
  const result = developFactoryState.results.get(suggestion.id);
  const open = (name, tab) => {
    const button = el("button", { type: "button", class: "btn small", id: `${head}-open`, "data-focus": "open", "data-icon": "external" },
      `Open ${name} in the Factory`);
    button.addEventListener("click", () => openFactoryAgent(name, button, tab));
    return el("div", { class: "develop-actions" }, button);
  };
  if (outcome.state === "used") {
    const agent = outcome.agent ?? offer.agent;
    const version = outcome.version ?? offer.version;
    const step = result?.step ?? `agent=${agent}@${version}`;
    return [
      el("p", { class: "small" }, `You chose release ${version} of ${agent}`, ...when),
      el("p", {}, "Its plan step: ", el("code", { text: step })),
      el("p", { class: "muted small", text: "Put the step in a plan to run the work with this agent. Nothing was granted, released or deployed." }),
      open(agent, "releases"),
    ];
  }
  if (outcome.state === "drafted") {
    const name = outcome.name ?? developFactoryDraftOf(offer).name;
    const problems = result?.problems ?? [];
    return [
      el("p", { class: "small" }, `Draft ${name} is in your Factory`, ...when),
      el("p", { class: "muted small", text: "A draft only: nothing is evaluated, released or deployed until you check, evaluate and release it." }),
      problems.length ? el("p", { class: "small", text: "What is left before it can be evaluated:" }) : null,
      problems.length ? developFactoryList(problems.map((p) => (p.fix ? `${p.message} ${p.fix}` : p.message))) : null,
      open(name, "overview"),
    ].filter(Boolean);
  }
  const agents = offer.kind === "agent" ? [offer.agent] : offer.kind === "choice" ? (offer.agents ?? []).map((f) => f.agent) : [];
  return [
    el("p", { class: "small" }, "You dismissed it", ...when),
    el("p", { class: "muted small", text: agents.length
      ? `${agents.join(", ")} ${agents.length === 1 ? "isn't" : "aren't"} suggested again in this session. Suggest an agent again for other work.`
      : "Suggest an agent again for other work." }),
  ];
}

/** Answers `suggestion`: uses agent `fit` of it, after you confirm, or dismisses it. */
async function developFactoryAnswer(suggestion, action, fit = null) {
  const session = developState.open;
  if (!session || developFactoryState.busy) return;
  const offer = suggestion.offer;
  if (action === "use") {
    const yes = await confirmDialog({
      title: `Use ${fit.agent} ${fit.version} for this work?`,
      body: `This records that you chose release ${fit.version} of ${fit.agent} for this session's work, and gives you the plan step that runs it. It grants no access, and releases or deploys nothing.`,
      confirm: `Use ${fit.agent} ${fit.version}`,
      irreversible: true,
    });
    if (!yes) return;
  }
  developFactoryState.busy = { id: suggestion.id, action, agent: fit?.agent ?? null };
  developFactoryState.errors.delete(suggestion.id);
  renderDevelopFeed();
  try {
    const body = action === "use"
      ? { suggestion: suggestion.id, confirm: true, ...(offer.kind === "choice" ? { agent: fit.agent } : {}) }
      : { suggestion: suggestion.id };
    const answer = await api(developFactoryPath(session, action), { method: "POST", body: JSON.stringify(body) });
    developFactoryState.busy = null;
    if (action === "use") developFactoryState.results.set(suggestion.id, { step: answer.step });
    developFactoryShow(action === "use" ? answer.session : answer);
    // Another session open meanwhile drew its card's buttons held: let them go.
    if (developState.open?.id !== session.id) renderDevelopFeed();
    const head = developFactoryHead(suggestion.id);
    if (developState.open?.id === session.id) $(action === "use" ? `#${head}-open` : `#${head}-h`)?.focus();
  } catch (err) {
    developFactoryState.busy = null;
    const doing = action === "use" ? `Using ${fit.agent} ${fit.version}` : "Dismissing it";
    developFactoryState.errors.set(suggestion.id, `${doing} failed: ${err.message}`);
    renderDevelopFeed();
  }
}

/** Create draft…: the dialog that asks for the new agent's name and creates its draft. */
function developFactoryDraft(suggestion, opener) {
  if (developFactoryState.busy) return;
  const offer = developFactoryDraftOf(suggestion.offer ?? {});
  developFactoryState.drafting = suggestion;
  const dialog = prepareDialog("#develop-factory-dialog");
  const name = $("#develop-factory-name");
  name.value = offer.name ?? "";
  name.removeAttribute("aria-invalid");
  $("#develop-factory-purpose").textContent = offer.purpose || "No purpose yet: write it in the Factory.";
  const requirements = (offer.requirements ?? []).map((r) => el("li", { text: r.text }));
  $("#develop-factory-requirements").replaceChildren(...(requirements.length ? requirements
    : [el("li", { class: "muted", text: "None yet: write them in the Factory." })]));
  $("#develop-factory-dialog-error").textContent = "";
  dialog.addEventListener("close", () => {
    if (developFactoryState.drafting === suggestion) developFactoryState.drafting = null;
    if (opener.isConnected) opener.focus({ preventScroll: true });
  }, { once: true });
  dialog.showModal();
  name.focus();
}

/** The draft dialog's Create draft: creates the draft by the name typed, in the session the
 * suggestion is in; the dialog stays open, with what was typed, to say why it couldn't. */
async function developFactoryCreate(event) {
  event.preventDefault();
  const submit = $("#develop-factory-submit");
  const suggestion = developFactoryState.drafting;
  const session = developState.open;
  if (buttonBusy(submit) || !suggestion || !session) return;
  const field = $("#develop-factory-name");
  const error = $("#develop-factory-dialog-error");
  const name = field.value.trim();
  if (!name) {
    error.textContent = "Give the draft a name first.";
    field.setAttribute("aria-invalid", "true");
    field.focus();
    return;
  }
  error.textContent = "";
  field.removeAttribute("aria-invalid");
  const restore = markBusy(submit, "Creating…");
  try {
    const answer = await api(developFactoryPath(session, "draft"), {
      method: "POST", body: JSON.stringify({ suggestion: suggestion.id, confirm: true, name }),
    });
    developFactoryState.results.set(suggestion.id, { problems: answer.problems ?? [] });
    developFactoryState.errors.delete(suggestion.id);
    developFactoryState.drafting = null;
    restore();
    $("#develop-factory-dialog").close();
    developFactoryShow(answer.session);
    if (developState.open?.id === session.id) $(`#${developFactoryHead(suggestion.id)}-open`)?.focus();
  } catch (err) {
    restore();
    error.textContent = `Creating the draft failed: ${err.message}`;
    // The agent says to pick another name, and send it as name, when that is what's wrong.
    if (/\bas name\b/.test(err.message)) {
      field.setAttribute("aria-invalid", "true");
      field.focus();
    }
  }
}
