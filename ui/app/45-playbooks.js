// ---------- playbooks ----------
let playbooks = [];
/** The playbook picker: the playbook picked, and its step (pick, then fill in). */
const playbookPicker = { name: null, step: "pick" };

async function loadPlaybooks() {
  playbooks = (await api("/api/playbooks")).playbooks;
  renderPlanExplain();
}

function nOf(n, word) {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

const PLAN_INTRO = [
  "**A plan runs several agent tasks on your peers, in order, and keeps evidence of what was proven.**",
  "",
  "Press **Start from a playbook…** for a ready-made one, or write your own, one step per line:",
  "",
  "- `claim: C-1 The parser handles empty input`: what must be true at the end",
  "- `fix @alice:app skill=implement-change verify=test claims=C-1 Make the parser accept empty input`: step `fix` runs on peer alice in her `app` folder; afterwards alice's runtime runs her `test` check, and the step only passes if it does",
  "- `review after fix approve @me claims=C-1 Approve the fix`: after `fix`, you sign off",
  "",
  "Other options: `attempts=3` (retry with the failures), `apply=fix` (another peer checks the commit independently), `context=` / `save=` (knowledge), `#squad` (any member of a squad). A claim is proven only by passing checks or a sign-off; the run is saved under **Evidence runs**.",
].join("\n");

/// What a playbook does, proves and needs, as Markdown.
function playbookText(p) {
  const o = p.outline;
  return [
    `**${p.name}: ${p.description}**`,
    "",
    "What it does, step by step:",
    ...o.steps.map((s, i) => `${i + 1}. ${s}`),
    "",
    "What it proves (only with passing checks or a sign-off):",
    ...o.claims.map(([id, claim]) => `- ${id}: ${claim}`),
    "",
    "What you need:",
    ...o.needs.map((n) => `- ${n}`),
  ].join("\n");
}

/// Explains the playbook the plan came from (or what a plan is) in the composer's help.
function renderPlanExplain() {
  syncPlanModels();
  syncPlanKind();
  const box = $("#plan-explain");
  if (state.mode !== "plan") {
    box.hidden = true;
    return;
  }
  const p = playbooks.find((x) => x.name === state.playbook);
  const text = p?.outline ? playbookText(p) : !$("#composer-input").value.trim() ? PLAN_INTRO : null;
  box.hidden = !text;
  if (text) {
    // Collapsed unless its owner opened it (remembered): the plan box stays in view.
    const details = el("details", { open: localStorage.getItem(EXPLAIN_KEY) === "open" },
      el("summary", { text: p?.outline ? `From the ${p.name} playbook: what it does` : "What is a plan?" }), renderMarkdown(text));
    details.addEventListener("toggle", () => localStorage.setItem(EXPLAIN_KEY, details.open ? "open" : "closed"));
    box.replaceChildren(details);
  }
}
const EXPLAIN_KEY = "p2pagents-plan-explain";

const CHECK_VARS = new Set(["build", "test", "lint", "secscan", "licenses", "secrets"]);
const APPROVER_VARS = new Set(["approver", "privacy_approver", "product_owner", "tech_lead", "security_champion", "leader"]);
const VAR_HELP = {
  peer: "The peer that does the work (connected peers that run tasks)",
  folder: "A folder that peer shares with you",
  reviewers: "A squad whose members review independently",
  approver: "Who signs off",
  privacy_approver: "Who accepts the privacy review (data dictionary and data flows)",
  product_owner: "Who accepts the spec, the prototype and the product review",
  tech_lead: "Who accepts the API contract and the technical review",
  security_champion: "Who accepts the threat model",
  leader: "Who accepts the plan in the leadership review",
  change: "What to change, in a sentence",
  change_id: "A short id for this change (letters, digits, -)",
  project: "The project's name",
  spec: "The feature's folder on this computer: specs/NNN-name in a Spec Kit project, or openspec/changes/<id> (a project folder with one feature works too). Or the https:// link of a Word, Markdown or text document on SharePoint or OneDrive, read through Work IQ with this profile's sign-in",
};
/// Help that differs in one playbook.
const PLAYBOOK_VAR_HELP = {
  "agent-factory": {
    change: "What the agent does, in a sentence",
    change_id: "The agent's name (letters, digits, -), as in proofkin factory",
    folder: "The folder (a git repository, shared with worktrees) the agent is kept in as code",
    reviewers: "The red-team squad: its members review the agent independently",
    security_champion: "Who accepts the agent's capabilities and threats",
    approver: "Who evaluates and releases the agent: its owner",
  },
  release: {
    folder: "The peer's clone of the repository to release: shared with worktrees and taking pull request steps",
    list: "The knowledge topic holding the list proofkin release notes printed (save it with proofkin kb add)",
    approver: "Who accepts the release notes and the version",
  },
  "review-docs": {
    folder: "The peer's folder with the documents, the code and the spec",
    docs: "What to review: all, or the documents' paths (for example design/architecture.md)",
  },
  "improve-docs": {
    folder: "The peer's folder (shared with worktrees) with the documents: the pull request comes from it",
    findings: "The findings to apply, as the Documents view filled them in",
    checks: "The checks that must pass after the change (design:arch, spec:spec…)",
    approver: "Who approves applying the findings: nothing changes before",
  },
  readiness: {
    folder: "The peer's folder (shared with worktrees) with spec/, design/ and the code: ready/ is written there",
    change: "The feature to judge for production, in a sentence",
    approver: "Who accepts the readiness package: then each gap is filed as an issue",
  },
};

/// The playbook picker's step: "pick" (the list and what each does) or "fill" (who and where).
function setPlaybookStep(step) {
  playbookPicker.step = step;
  const p = playbooks.find((x) => x.name === playbookPicker.name);
  $("#playbook-step-pick").hidden = step !== "pick";
  $("#playbook-step-fill").hidden = step !== "fill";
  $("#playbook-back").hidden = step !== "fill";
  $("#playbook-submit").textContent = step === "pick" ? "Next: who and where" : "Fill in the plan";
  $("#playbook-h").textContent = step === "pick" ? "Start from a playbook" : `${p?.name ?? "Playbook"}: who and where`;
  $("#playbook-desc").textContent = step === "pick"
    ? "A playbook is a ready-made plan for one stage of the lifecycle. Pick one to see what it does, then say who does the work and where."
    : `${p?.description ?? ""}. The plan is checked before it runs.`;
  $("#playbook-error").textContent = "";
}

/// Shows what playbook `name` does, proves and needs, beside the list.
function showPlaybookDetail(name) {
  const p = playbooks.find((x) => x.name === name);
  if (!p) return;
  playbookPicker.name = name;
  const o = p.outline;
  const remove = p.saved ? el("button", { type: "button", class: "btn small danger", text: "Remove playbook", "aria-label": `Remove the saved playbook ${p.name}` }) : null;
  remove?.addEventListener("click", () => removePlaybook(p.name));
  // Without the parts a playbook doesn't have: replaceChildren would show a null as "null".
  $("#playbook-detail").replaceChildren(...[
    el("h3", { text: p.name }),
    p.saved ? el("p", { class: "muted small", text: "Saved from a plan in this profile (Graph view › Save as a playbook…)." }) : null,
    el("p", { class: "muted", text: p.description }),
    ...(o ? [
      el("h4", { text: "What it does" }),
      el("ol", {}, ...o.steps.map((s) => el("li", {}, inlineMd(s)))),
      el("h4", { text: "What it proves" }),
      el("ul", {}, ...o.claims.map(([id, claim]) => el("li", {}, el("strong", { text: `${id} ` }), inlineMd(claim)))),
      el("h4", { text: "What you need" }),
      el("ul", {}, ...o.needs.map((n) => el("li", {}, inlineMd(n)))),
    ] : [el("p", { class: "form-error", text: "Its plan no longer reads as a plan: save it again from the plan editor, or remove it." })]),
    p.text || remove ? el("p", { class: "pb-detail-actions" }, p.text ? el("button", {
      "data-icon": "plans",
      type: "button", class: "btn small", "aria-label": `View graph of the ${p.name} playbook's steps`,
      onclick: (e) => openGraph(planGraph.fromText(playbookPlanText(p)), `Playbook ${p.name}: its steps`, e.currentTarget),
    }, "View graph") : null, remove) : null,
  ].filter(Boolean));
}

/// Removes saved playbook `name`, once its owner confirms; the built-in ones stay.
async function removePlaybook(name) {
  const ok = await confirmDialog({
    title: `Remove the playbook ${name}?`,
    body: "It is no longer offered when you start a plan. Plans you started from it, and their runs, stay.",
    confirm: "Remove playbook",
    danger: true,
    irreversible: true,
    focusFallback: () => $("#playbook-choices input:checked"),
  });
  if (!ok) return;
  try {
    await api(`/api/playbooks/${encodeURIComponent(name)}`, { method: "DELETE" });
    await loadPlaybooks();
    if ($("#playbook-dialog").open) {
      if (playbooks.length) openPlaybookPicker();
      else $("#playbook-dialog").close();
    }
    toast(`Removed the playbook ${name}`);
  } catch (err) {
    $("#playbook-error").textContent = err.message;
  }
}

/// Playbook `p`'s plan with each {{var}} as its default, else its name: who and where are
/// asked next.
function playbookPlanText(p) {
  const value = (name) => p.vars?.find((v) => v.name === name)?.default || name;
  return p.text.replace(/\{\{([A-Za-z0-9_-]+)\}\}/g, (_, name) => value(name));
}

/// Opens the playbook picker: every playbook with what it is for, and the details of
/// the one picked; next, who does the work and where.
function openPlaybookPicker() {
  if (!playbooks.length) {
    toast("The playbooks are still loading; try again in a moment", "error");
    return;
  }
  prepareDialog("#playbook-dialog");
  const want = playbooks.some((x) => x.name === state.playbook) ? state.playbook
    : playbooks.some((x) => x.name === playbookPicker.name) ? playbookPicker.name : playbooks[0].name;
  $("#playbook-choices").replaceChildren(...playbooks.map((p) => {
    const radio = el("input", { type: "radio", name: "playbook", value: p.name, checked: p.name === want });
    radio.addEventListener("change", () => showPlaybookDetail(p.name));
    return el("label", { class: "pick-card" }, radio,
      el("span", { class: "pick-body" },
        el("span", { class: "pick-name" }, p.name, p.saved ? el("span", { class: "badge neutral pick-saved", text: "Saved" }) : null),
        el("span", { class: "pick-desc", text: p.description }),
        el("span", { class: "pick-meta", text: p.outline ? `${nOf(p.outline.steps.length, "step")} · proves ${nOf(p.outline.claims.length, "claim")}` : "Its plan no longer reads as a plan" })));
  }));
  showPlaybookDetail(want);
  setPlaybookStep("pick");
  $("#playbook-dialog").returnValue = "";
  $("#playbook-dialog").showModal();
  $("#playbook-choices input:checked")?.focus();
}

/// Opens playbook `name`'s fill step with `preset` values (a select keeps its own when it
/// has no such option), in plan mode; `before` runs first (it closes the opener's dialog).
/// Answers what stopped it, or null.
function openPlaybookFill(name, preset = {}, { before } = {}) {
  if (!playbooks.some((x) => x.name === name)) {
    return playbooks.length ? `There is no playbook ${name} here.` : "The playbooks are still loading; try again in a moment.";
  }
  prepareDialog("#playbook-dialog");
  before?.();
  if (state.mode !== "plan") document.querySelector('[data-mode="plan"]')?.click();
  playbookPicker.name = name;
  renderPlaybookVars(name);
  for (const [key, value] of Object.entries(preset)) {
    const field = $(`#pb-var-${key}`);
    if (!field || value == null) continue;
    if (field instanceof HTMLSelectElement && ![...field.querySelectorAll("option")].some((o) => o.value === value)) continue;
    field.value = value;
    field.dispatchEvent(new Event("change"));
  }
  setPlaybookStep("fill");
  $("#playbook-dialog").returnValue = "";
  $("#playbook-dialog").showModal();
  $("#playbook-vars").querySelector("select, input")?.focus();
  return null;
}

/// The values playbook `name` needs: peers, their folders and checks, approvers, squads.
function renderPlaybookVars(name) {
  const p = playbooks.find((x) => x.name === name);
  playbookPicker.name = name;
  $("#playbook-replaces").hidden = !$("#composer-input").value.trim();
  const workers = state.peers.filter((x) => x.capabilities.length);
  const select = (name, options, value) => {
    const s = el("select", { name }, ...options.map(([v, label]) => el("option", { value: v, text: label })));
    if (options.some(([v]) => v === value)) s.value = value;
    return s;
  };
  const fields = {};
  const box = $("#playbook-vars");
  box.replaceChildren();
  const peerShares = () => workers.find((w) => w.name === fields.peer?.value)?.shares ?? [];
  const folderChecks = () => peerShares().find((s) => s.name === fields.folder?.value)?.checks ?? [];
  const refreshFolder = () => {
    if (!(fields.folder instanceof HTMLSelectElement)) return;
    const shares = peerShares();
    const want = fields.folder.value || p.vars.find((v) => v.name === "folder")?.default;
    fields.folder.replaceChildren(...(shares.length
      ? shares.map((s) => el("option", { value: s.name, text: folderChoiceLabel(s, { details: true }) }))
      : [el("option", { value: "", text: "(this peer shares no folder with you)" })]));
    if (shares.some((s) => s.name === want)) fields.folder.value = want;
    refreshChecks();
  };
  const refreshChecks = () => {
    const checks = folderChecks();
    for (const [name, field] of Object.entries(fields)) {
      if (!CHECK_VARS.has(name)) continue;
      const want = checks.includes(name) ? name : field.value;
      field.replaceChildren(...(checks.length
        ? checks.map((c) => el("option", { value: c, text: c }))
        : [el("option", { value: name, text: `${name} (the folder has no checks yet)` })]));
      field.value = checks.includes(want) ? want : checks[0] ?? name;
    }
  };
  for (const v of p.vars) {
    let field;
    if (v.name === "peer") {
      field = select("peer", workers.length ? workers.map((w) => [w.name, `${w.name} (${w.capabilities.map(providerLabel).join(", ")})`]) : [["", "(no connected peer runs tasks)"]], v.default);
      field.addEventListener("change", refreshFolder);
    } else if (v.name === "folder") {
      field = el("select", { name: "folder" });
      field.addEventListener("change", refreshChecks);
    } else if (CHECK_VARS.has(v.name)) {
      field = el("select", { name: v.name }, el("option", { value: v.default, text: v.default }));
    } else if (APPROVER_VARS.has(v.name)) {
      field = select(v.name, [["me", "me (you, in this UI)"], ...state.trusted.map((t) => [t.name, t.name])], v.default);
    } else if (v.name === "reviewers" && (state.squads ?? []).length) {
      field = select("reviewers", state.squads.map((s) => [s.name, s.built_in
        ? `#${s.name} (every peer on your allowlist)` : `#${s.name} (${s.members.map((m) => m.name).join(", ")})`]), v.default);
    } else {
      field = el("input", { type: "text", name: v.name, value: v.default ?? "", spellcheck: "false", autocomplete: "off" });
      if (v.name === "spec") field.placeholder = "e.g. D:\\src\\shop\\specs\\001-photo-albums";
    }
    fields[v.name] = field;
    field.id = `pb-var-${v.name}`;
    field.required = v.default == null;
    const noWorker = v.name === "peer" && !workers.length;
    const help = noWorker ? NO_WORKER
      : CHECK_VARS.has(v.name) ? `The folder's check that runs as "${v.name}"`
      : PLAYBOOK_VAR_HELP[p.name]?.[v.name] ?? VAR_HELP[v.name];
    if (help) field.setAttribute("aria-describedby", `${field.id}-hint`);
    box.append(el("div", { class: "field" },
      el("label", { for: field.id, text: field.required ? `${v.name} (required)` : v.name }),
      field,
      help ? el("span", { class: `small hint-text ${noWorker ? "warn-text" : "muted"}`, id: `${field.id}-hint`, text: help }) : null));
  }
  refreshFolder();
}

const NO_WORKER = "None of your connected peers runs tasks yet. Add one under Settings › Peers and allowlist (Add peer); its agent needs Copilot, Claude or Codex signed in.";

/// Flags the fill step's empty required values; shows what to do and focuses the
/// first. True if every required value is there.
function checkPlaybookVars() {
  const fields = [...document.querySelectorAll("#playbook-vars [name]")];
  const missing = fields.filter((f) => f.required && !f.value.trim());
  for (const f of fields) {
    if (missing.includes(f)) f.setAttribute("aria-invalid", "true");
    else f.removeAttribute("aria-invalid");
  }
  if (!missing.length) return true;
  $("#playbook-error").textContent = missing[0].name === "peer" && !missing[0].value
    && !state.peers.some((x) => x.capabilities.length)
    ? "No peer can do this work yet: see the note under peer."
    : `Fill in ${missing.map((f) => f.name).join(", ")}.`;
  missing[0].focus();
  return false;
}

async function submitPlaybook(e) {
  e.preventDefault();
  const error = $("#playbook-error");
  if (playbookPicker.step === "pick") {
    const picked = $("#playbook-choices input:checked")?.value;
    if (!picked) {
      error.textContent = "Pick a playbook.";
      return;
    }
    renderPlaybookVars(picked);
    setPlaybookStep("fill");
    $("#playbook-vars").querySelector("select, input")?.focus();
    return;
  }
  const name = playbookPicker.name;
  if (!checkPlaybookVars()) return;
  const vars = Object.fromEntries([...document.querySelectorAll("#playbook-vars [name]")].map((i) => [i.name, i.value]));
  const button = $("#playbook-submit");
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Filling in…");
  try {
    const res = await api(`/api/playbooks/${encodeURIComponent(name)}`, { method: "POST", body: JSON.stringify({ vars }) });
    $("#composer-input").value = res.text;
    state.playbook = name;
    $("#playbook-dialog").close("filled");
    renderPlanExplain();
    const ok = await checkPlan(res.text);
    // An imported spec: what was found (its warnings are at the top of the plan).
    const imported = res.notes?.length ? `${res.notes[0]} ` : "";
    toast(ok ? `${imported}Playbook filled in and checked: review it, then Ctrl+Enter to run` : `${imported}Playbook filled in, but it has problems (see under the plan)`, ok ? "" : "error");
  } catch (err) {
    const candidates = err.body?.candidates ?? [];
    const spec = $("#pb-var-spec");
    if (candidates.length && spec) {
      error.replaceChildren(`That folder has ${candidates.length} specs. Pick one:`,
        el("span", { class: "spec-picks" }, ...candidates.map((c) => el("button", {
          type: "button", class: "btn small", title: c.path,
          onclick: () => {
            spec.value = c.path;
            error.textContent = "";
            $("#playbook-submit").focus();
          },
        }, `${c.id}: ${c.title}`))));
    } else {
      error.textContent = err.message;
    }
  } finally {
    restore();
    button.textContent = playbookPicker.step === "pick" ? "Next: who and where" : "Fill in the plan";
  }
}

/// The colors behind a plan's text box (ui/plan-colors.js), if its script loaded: without
/// it the box is the plain text box.
function planLayer() {
  return typeof planColors === "undefined" ? null : planColors;
}

/// The suggestions as a plan is typed (ui/plan-suggest.js), if its script loaded: without
/// it the box is the plain text box.
function planSuggestions() {
  return typeof planSuggest === "undefined" ? null : planSuggest;
}

/// The hint under a plan's text box (in Plan mode, and the plan editor's Text view) that
/// says what the box does as you type: shown, and describing the box, while it holds a
/// plan (`on`); a task prompt is plain text, so it has no such hint.
function showPlanHint(input, hint, on) {
  hint.hidden = !on;
  mdPreview.describe(input, hint.id, on);
}

/// What the plan's text boxes suggest, by what is typed at the caret, from what the page
/// knows when asked: who runs a step, after @ or #, from the peers, their folders and the
/// squads; an issue, after # in issue= or track:, from the plans in Tasks (titled as GitHub
/// said when Track on GitHub looked one up); an option's values, from the folder the step
/// runs in (as the plan builder finds it), your skills and its peers' models; the plan's
/// steps in after and apply=.
const PLAN_SUGGEST_SOURCES = {
  target: () => planSuggestions()?.targetChoices(state, {
    squadTargets, notice: availabilityNotice, folderLabel: (s) => folderChoiceLabel(s, { lowerAccess: true }),
  }) ?? [],
  issue: (typing, text) => planSuggestions()?.issueChoices(state, {
    repo: planText.trackerForPlan(text, tracker)?.repo ?? null, titles: lookedUpIssues(),
  }) ?? [],
  value: (typing, text) => planSuggestions()?.valueChoices(typing, text, state, {
    folder: (target) => planBuilder.folderOf(target), agents: stepAgents,
  }) ?? [],
  step: (typing, text) => planSuggestions()?.stepChoices(typing, text) ?? [],
};

/// The issues Track on GitHub looked up, as GitHub said them, by URL.
function lookedUpIssues() {
  const issues = [...trackLookups.values()].map((l) => l.data?.issue).filter((i) => i?.url);
  return new Map(issues.map((i) => [i.url, i]));
}

/// What the chat composer suggests as a message is typed (plan-text.js mentionAt says where
/// @ or # is typed), from the plan's text boxes' sources: after @ the peers (online first)
/// and this agent, the names a message shows as chips; after # the squads and the issues of
/// the plans in Tasks, #N in the linked tracker's repository, where #N links. Shown only:
/// who gets a message is its conversation's, whoever it mentions.
const CHAT_SUGGEST_SOURCES = {
  mention: (typing, text) => planSuggestions()?.messageChoices(
    PLAN_SUGGEST_SOURCES.target(typing, text),
    planSuggestions()?.issueChoices(state, { repo: chatRefs().issues, titles: lookedUpIssues() }),
    {
      me: state.me?.name ?? null,
      worker: (name) => {
        const known = [...(state.peers ?? []), ...(state.trusted ?? [])].find((p) => p.name === name);
        return Boolean(known?.id) && agentKind(known.id) === "worker";
      },
    },
  ) ?? [],
};

/// A button that makes one of the plan check's fixes in the plan `input` (the composer
/// or the plan editor), then checks the plan again into `box`.
function fixButton(f, input, box) {
  return el("button", {
    type: "button", class: "btn small", title: "Change the plan this way",
    onclick: () => {
      input.value = planText.applyFix(input.value, f.edits);
      const building = input.id === "plan-editor-text" && planBuilder.active();
      if (building) planBuilder.load(input.value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
      if (!building) input.focus();
      checkPlan(input.value, box, input).catch(() => {});
    },
  }, f.label);
}

/// One of the plan check's info notes as its line in the check list (#2034): an info line,
/// collapsed to what it says until opened to say why.
function planCheckInfo(p) {
  const at = p.message.indexOf(": ");
  const gist = at < 0 ? p.message : p.message.slice(0, at);
  const why = at < 0 ? null : p.message.slice(at + 2);
  return el("li", { class: "info" },
    el("details", {},
      el("summary", {}, el("strong", { text: `Info${p.step ? ` (step ${p.step})` : ""}: ` }), gist),
      why ? el("p", { class: "muted small", text: why }) : null));
}

/// What the plan's model steps run on and cost before it starts (#2269), as the check
/// estimates it: the plan's total, then each step's model, reasoning effort and premium
/// requests; nothing for a plan without model steps.
function planCheckEstimate(estimate) {
  if (!estimate?.steps?.length) return [];
  return [
    el("p", { class: "plan-estimate", text: estimate.text }),
    el("ul", { class: "plan-estimate" }, ...estimate.steps.map((s) => el("li", { text: s.text }))),
  ];
}

function hidePlanCheck(box) {
  box.hidden = true;
  box.removeAttribute("aria-busy");
  box.replaceChildren();
}

/// Invalidate the previous check as soon as the text changes, even during the typing
/// pause. The editor's views share a panel, independent of the composer's.
function pendingPlanCheck(box, input, text) {
  box.planCheckSeq = (box.planCheckSeq ?? 0) + 1;
  const editor = input.id === "plan-editor-text";
  if (!box.hasAttribute("aria-busy")) planLayer()?.checked(input, text, []);
  if (editor && planBuilder.active()) planBuilder.checked(null);
  if (!text.trim()) {
    hidePlanCheck(box);
    if (editor) planBuilder.graphChecked?.(null, text);
  } else {
    box.hidden = false;
    box.setAttribute("aria-busy", "true");
    box.replaceChildren(el("p", { class: "muted", text: "Checking the plan…" }));
  }
  return box.planCheckSeq;
}

/// Checks the plan against connected peers, folders, checks, squads, knowledge and
/// skills. Run plan needs its own answer even if another check now owns the panel.
async function checkPlan(text, box = $("#plan-problems"), input = $("#composer-input")) {
  const seq = pendingPlanCheck(box, input, text);
  if (!text.trim()) return false;
  // Run plan sends trimmed text. Watch the box's original value for changes.
  const value = input.value;
  const current = () => box.planCheckSeq === seq && input.value === value;
  try {
    const res = await api("/api/plans/check", { method: "POST", body: JSON.stringify({ text, ...planDraftRevision(input) }) });
    if (!current()) return res.ok;
    return drawPlanCheck(res, text, box, input);
  } catch (err) {
    if (current()) showRequestError(box, err);
    throw err;
  } finally {
    // A programmatic change (for instance a plan starting) needn't fire input.
    // Retire this check, but never clear a newer check's busy state.
    if (box.planCheckSeq === seq) {
      if (input.value === value) box.removeAttribute("aria-busy");
      else hidePlanCheck(box);
    }
  }
}

/// Shows the problems under the plan, with buttons for the fixes the check offers
/// (in the builder, on the cards), then its info notes and model costs.
function drawPlanCheck(res, text, box, input) {
  const graphing = input.id === "plan-editor-text";
  // The plan editor's check also says what the last draft found that the check of the text
  // alone can't, such as a `// decision:` line the draft dropped (#2728).
  if (graphing) Object.assign(res, planDraftProblems(text, res));
  // Each problem is underlined on its line of the plan's text, too.
  planLayer()?.checked(input, text, res.problems);
  // And marked on its step in the Graph view.
  if (graphing) planBuilder.graphChecked?.(res, text);
  if (graphing && planBuilder.active()) {
    planBuilder.checked(res);
    return res.ok;
  }
  const notes = res.problems.filter((p) => p.info);
  const problems = res.problems.filter((p) => !p.info);
  const ready = el("p", { class: "ok", text: `✓ Ready to run: ${nOf(res.steps, "step")}, ${nOf(res.claims, "claim")}` });
  const estimate = planCheckEstimate(res.estimate);
  // The factory agents its model steps act as or are recommended (#3048), last.
  const agents = planCheckAgents(res.agents, input, box);
  if (!res.problems.length) {
    box.replaceChildren(ready, ...estimate, ...agents);
    return true;
  }
  box.replaceChildren(
    problems.length ? el("p", { class: res.ok ? "warn" : "bad", text: res.ok ? "Ready to run, with warnings:" : "Can't run yet:" }) : ready,
    el("ul", {}, ...problems.map((p) => el("li", { class: p.error ? "bad" : "warn" },
      el("strong", { text: `${p.error ? "Error" : "Warning"}${p.step ? ` (step ${p.step})` : ""}: ` }), p.message,
      planCheckFixes(p, (f) => fixButton(f, input, box)), planCheckDetails(p))),
      ...notes.map(planCheckInfo)),
    ...estimate, ...agents);
  return res.ok;
}

function schedulePlanCheck() {
  const box = $("#plan-problems");
  clearTimeout(box.planCheckTimer);
  if (state.mode !== "plan" && !box.hasAttribute("aria-busy")) return;
  const input = $("#composer-input");
  const text = state.mode === "plan" ? input.value : "";
  const seq = pendingPlanCheck(box, input, text);
  if (text.trim()) box.planCheckTimer = setTimeout(() => {
    if (box.planCheckSeq === seq) checkPlan(input.value).catch(() => {});
  }, 900);
}

// ---------- how a plan's run is tracked ----------
const trackLookups = new Map();
const trackRepoLookups = new Map();
const TRACK_LOOKUP_KEPT_MS = 60_000;

function trackLookup(cache, refresh) {
  let pending = null;
  let timer = null;
  return (key, url) => {
    if (pending !== key) {
      clearTimeout(timer);
      pending = null;
    }
    if (!key) return null;
    const cached = cache.get(key);
    if (cached && Date.now() - cached.at < (cached.error ? 10_000 : TRACK_LOOKUP_KEPT_MS)) return cached;
    if (pending === key) return null;
    pending = key;
    timer = setTimeout(async () => {
      try {
        cache.set(key, { data: await api(url), at: Date.now() });
      } catch (err) {
        cache.set(key, { error: err.message, at: Date.now() });
      }
      if (pending === key) pending = null;
      refresh();
    }, 400);
    return null;
  };
}

function trackChoice(box, input, changed, shown) {
  const noteId = `${box.id}-note`;
  // A run tracked in Azure Boards (#1891) gets, or works on, a work item rather than an issue:
  // sync says which.
  const where = el("span", { text: "Track on GitHub" });
  const fresh = el("option", { value: "new", text: "New issue" });
  const existingOption = el("option", { value: "issue", text: "Existing issue…" });
  const kind = el("select", { id: `${box.id}-kind`, "aria-describedby": noteId },
    fresh,
    existingOption,
    el("option", { value: "off", text: "Don't track" }));
  const repo = el("input", {
    type: "text", id: `${box.id}-repo`, placeholder: "owner/repo", size: "20", spellcheck: "false", autocomplete: "off",
    "aria-describedby": noteId,
  });
  const number = el("input", {
    type: "text", id: `${box.id}-issue`, placeholder: "#12 or owner/repo#12", size: "20", spellcheck: "false", autocomplete: "off",
    "aria-describedby": noteId,
  });
  const numberName = el("span", { text: "Issue" });
  const numberField = el("label", { class: "track-field small" }, numberName, number);
  const note = el("p", { id: noteId, class: "plan-track-note", "aria-live": "polite" });
  box.replaceChildren(el("label", { class: "track-field small" }, where, kind),
    el("label", { class: "track-field small" }, "Repository", repo), numberField, note);
  let picking = false;
  let asked = false;
  let said = "";
  const write = (value) => {
    input.value = value;
    changed();
  };
  /// The plan with its track: line set to `value` (null: none). A work item's project tracked
  /// the run (#1891): unless the new line names where, that project still does.
  const retrack = (value) => {
    const was = planText.trackOf(input.value);
    let text = planText.setTrack(input.value, value);
    if (was.kind === "workitem" && was.repo && planText.trackerOf(text) == null && planText.trackOf(text).repo == null) {
      text = planText.setTrackingRepo(text, was.repo, planText.defaultTrackerForPlan(text, tracker)?.repo);
    }
    return text;
  };
  const writeIssue = (issue) => {
    picking = !issue;
    const value = issue?.kind === "workitem" ? planText.workItemRef(issue) : issue ? planText.issueRef(issue) : null;
    let text = retrack(value);
    const override = planText.trackerOf(text);
    if (issue?.repo && override != null && !planText.sameTrackerRepo(issue.repo, override)) {
      const linked = planText.defaultTrackerForPlan(text, tracker)?.repo;
      text = planText.setTrackingRepo(text, issue.repo, linked);
    }
    write(text);
  };
  /// What the Issue field's `value` names: an issue on GitHub, or a work item in Azure Boards
  /// (#1891), as ado:organization/project#N, or as #N where Azure Boards track the run.
  const named = (value) => {
    const typed = value.trim();
    if (planText.namesBoards(typed)) return planText.namedWorkItem(typed);
    const issue = planText.namedIssue(typed) ?? planText.hostedIssue(typed);
    const project = planText.boardsProject(planText.trackerForPlan(input.value, tracker)?.repo);
    return project && issue && !issue.repo
      ? planText.namedWorkItem(`ado:${project.organization}/${project.project}#${issue.number}`) : issue;
  };
  kind.addEventListener("change", () => {
    picking = kind.value === "issue";
    asked = false;
    if (picking) {
      number.value = "";
      writeIssue(null);
      number.focus();
    } else write(retrack(kind.value === "off" ? "off" : null));
  });
  repo.addEventListener("input", () => {
    const linked = planText.defaultTrackerForPlan(input.value, tracker)?.repo;
    write(planText.setTrackingRepo(input.value, repo.value.trim(), linked));
  });
  repo.addEventListener("blur", () => sync());
  number.addEventListener("input", () => writeIssue(named(number.value)));
  const lookupRepo = trackLookup(trackRepoLookups, () => sync());
  const lookupIssue = trackLookup(trackLookups, () => sync());
  const sync = () => {
    const text = input.value;
    const now = planText.trackOf(text);
    const destination = planText.trackerForPlan(text, tracker);
    const name = destination?.repo ?? "";
    // An Azure DevOps project's Azure Boards: nothing to look up on GitHub.
    const boards = planText.namesBoards(name);
    // A tracker link to an Azure DevOps project, or a plan tracked in one, needs no GitHub
    // sign-in (#1891).
    const reachable = tracker?.signed_in || trackerInBoards(tracker?.tracker) || trackerInBoards(tracker?.tasks) || boards;
    box.hidden = !reachable || !shown();
    // Existing issue… (Existing work item… in Azure Boards) picked, before its number is typed.
    const track = picking && now.kind === "new" ? { kind: boards ? "workitem" : "issue" } : now;
    const existing = track.kind === "issue" || track.kind === "workitem";
    kind.value = existing ? "issue" : track.kind;
    numberField.hidden = !existing;
    const ref = track.kind === "workitem" ? track.id && planText.workItemRef(track) : track.number && planText.issueRef(track);
    if (ref && document.activeElement !== number) number.value = ref;
    where.textContent = boards ? "Track in Azure Boards" : "Track on GitHub";
    fresh.textContent = boards ? "New work item" : "New issue";
    existingOption.textContent = boards ? "Existing work item…" : "Existing issue…";
    numberName.textContent = track.kind === "workitem" ? "Work item" : "Issue";
    number.setAttribute("placeholder", boards ? "#12 or ado:organization/project#12" : "#12 or owner/repo#12");
    // Where the issue is is the agent's to say (#4430): never the linked tracker's of that number.
    const placed = boards ? null : planText.placedNote(text);
    if (document.activeElement !== repo) repo.value = placed ? track.repo ?? planText.trackerOf(text) ?? "" : name;
    const slot = planText.planKind(text) === "task" ? "&for=tasks" : "";
    const active = !box.hidden && track.kind !== "off";
    const valid = placed || (boards ? planText.boardsProject(name) !== null : planText.validTrackerRepo(name));
    const linked = destination && (destination === tracker?.tracker || destination === tracker?.tasks);
    const details = active && valid && !placed && !boards && !linked;
    const checked = lookupRepo(details ? `${name}${slot}` : null,
      `/api/tracker/repo?name=${encodeURIComponent(name)}${slot}`);
    const conflict = !placed && track.repo && !planText.sameTrackerRepo(track.repo, name);
    const lookup = active && valid && !placed && !boards && !conflict && track.number ? `${name}#${track.number}${slot}` : null;
    const found = lookupIssue(lookup,
      `/api/tracker/issues/${track.number}?repo=${encodeURIComponent(name)}${slot}`);
    if (box.hidden) return;
    const needed = !placed && asked && existing && (!(track.number ?? track.id) || !name);
    const differs = track.kind === "workitem" ? `The work item is in ${track.repo}, not ${name}. Use its project in both fields.`
      : `The issue is in ${track.repo}, not ${name}. Use the same repository in both fields.`;
    const { parts, warn } = !active ? planText.trackNote(track, destination)
      : placed ? { parts: placed }
      : conflict ? { parts: [differs], warn: true }
        : name && !valid ? { parts: [boards ? "Enter an Azure DevOps project as ado:organization/project." : "Enter a GitHub repository as owner/repo."], warn: true }
          : checked?.error ? { parts: [`Couldn't look up ${name}: ${checked.error}`], warn: true }
            : details && !checked ? { parts: [`Looking up ${name}…`] }
              : planText.trackNote(track, checked?.data ?? destination, found?.error ? found : found?.data);
    const next = JSON.stringify(parts);
    if (said !== next) {
      said = next;
      note.replaceChildren(...parts.map((p) => (typeof p === "string" ? p : externalLink(p.href, p.text, p.label))));
    }
    note.classList.toggle("warn", Boolean(warn || needed));
    repo.setAttribute("aria-invalid", String(Boolean(active && ((name && !valid) || checked?.error || (needed && !name)))));
    number.setAttribute("aria-invalid", String(Boolean(found?.data && !found.data.issue) || needed));
  };
  input.addEventListener("input", sync);
  const ready = () => {
    const track = planText.trackOf(input.value);
    const destination = planText.trackerForPlan(input.value, tracker);
    if (box.hidden || planText.placedNote(input.value)
      || !(picking && track.kind === "new" || track.kind === "issue" && !destination?.repo)) return true;
    asked = true;
    sync();
    // An incomplete tracking choice can block Run or Schedule after its popover closed.
    const options = box.closest("[popover]");
    if (options && !options.matches(":popover-open")) options.showPopover();
    (repo.value ? number : repo).focus();
    return false;
  };
  return { sync, ready };
}
let planTrack = { sync() {}, ready: () => true };
let editorTrack = { sync() {}, ready: () => true };

function stepAgents(target, provider) {
  if (!target) return [];
  const [who] = target.slice(1).split(":");
  if (target.startsWith("#")) {
    const squad = state.squads?.find((s) => s.name === who);
    return squad ? squadServing(squad, provider) : [];
  }
  return state.peers.filter((p) => p.name === who && p.capabilities.includes(provider));
}

function planModelChoice(prefix, input, changed, shown) {
  const box = $(`#${prefix}models`);
  const model = $(`#${prefix}model`);
  const effort = $(`#${prefix}effort`);
  const name = $(`#${prefix}model-name`);
  const mixed = $(`#${prefix}models-mixed`);
  let naming = false;
  let lastText = input.value;
  const sync = () => {
    if (input.value !== lastText) naming = false;
    lastText = input.value;
    const steps = shown() ? planText.modelSteps(input.value) : [];
    box.hidden = !steps.length;
    if (box.hidden) {
      naming = false;
      return;
    }
    const byProvider = new Map();
    for (const step of steps) {
      const provider = step.using ?? "copilot";
      if (!byProvider.has(provider)) byProvider.set(provider, new Set());
      for (const peer of stepAgents(step.target, provider)) byProvider.get(provider).add(peer);
    }
    const providers = [...byProvider.keys()];
    const different = providers.length > 1;
    const current = planText.modelsOf(input.value);
    const pick = planModelOptions(byProvider, current);
    model.replaceChildren(...modelOptionNodes(pick.models));
    model.disabled = different;
    naming = naming && !different && pick.models.some((o) => o.value === OTHER_MODEL);
    model.value = naming ? OTHER_MODEL : pick.model;
    name.closest("label").hidden = !naming;
    effort.replaceChildren(...modelOptionNodes(pick.efforts));
    effort.value = pick.effort;
    effort.disabled = pick.fixed;
    mixed.hidden = !different;
    if (different) {
      const list = `${providers.slice(0, -1).join(", ")} and ${providers.at(-1)}`;
      mixed.textContent = `Its steps use ${list}: pick each step's model in the editor`
        + (current.model !== null ? ". Remove the model: line in Text." : "");
    }
  };
  const write = (value) => {
    naming = false;
    input.value = planText.setModels(input.value, value);
    changed();
  };
  model.addEventListener("change", () => {
    if (model.value === OTHER_MODEL) {
      naming = true;
      name.value = planText.modelsOf(input.value).model ?? "";
      sync();
      name.focus();
    } else write({ model: model.value || null });
  });
  const nameModel = () => { if (naming) write({ model: name.value.trim() || null }); };
  name.addEventListener("change", nameModel);
  name.addEventListener("keydown", (event) => {
    const { key, isComposing } = event;
    if (key !== "Enter" || isComposing) return;
    event.preventDefault();
    nameModel();
    model.focus();
  });
  effort.addEventListener("change", () => write({ effort: effort.value || null }));
  return sync;
}
let syncPlanModels = () => {};
let syncEditorModels = () => {};

/// The Kind choice beside Track on GitHub (in the composer and the plan editor): what
/// kind of work the plan is, read from and written to its kind: line in `input`, then
/// `changed()`; `shown()` says when it applies. The line under it says, when the run is
/// tracked, what the kind does to the run's issues. Returns `sync`, which brings it up
/// to date with the text.
function planKindChoice(prefix, input, changed, shown) {
  const box = $(`#${prefix}kind-choice`);
  const select = $(`#${prefix}kind`);
  const note = $(`#${prefix}kind-note`);
  select.replaceChildren(el("option", { value: "", text: "None" }),
    ...planText.KINDS.map((k) => el("option", { value: k.value, text: k.name })));
  // A kind the plan check refuses, shown as written until another is picked.
  const other = el("option");
  // What the note says now.
  let said = "";
  const sync = () => {
    box.hidden = !shown();
    if (box.hidden) return;
    const value = planText.planKind(input.value) ?? "";
    if (value && !planText.KINDS.some((k) => k.value === value)) {
      other.value = value;
      other.textContent = value;
      if (!other.parentNode) select.append(other);
    } else other.remove();
    select.value = value;
    // A kind labels and types the run's GitHub issues; work items in Azure Boards (#1891) get neither.
    const destination = planText.trackerForPlan(input.value, tracker);
    const tracked = destination && !planText.namesBoards(destination.repo) && planText.trackOf(input.value).kind !== "off";
    const parts = !tracked ? [] : value ? planText.kindNote(input.value)
      : ["Pick a kind to label the run's issues, and set their type where the repository has issue types."];
    note.hidden = !parts.length;
    // Only a change is drawn: typing in the plan redraws nothing.
    const next = JSON.stringify(parts);
    if (said !== next) {
      said = next;
      note.replaceChildren(...parts.map((p) => (typeof p === "string" ? p : el("code", { text: p.code }))));
    }
  };
  select.addEventListener("change", () => {
    input.value = planText.setKind(input.value, select.value || null);
    changed();
  });
  input.addEventListener("input", sync);
  return sync;
}
let syncPlanKind = () => {};
let syncEditorKind = () => {};

// ---------- plan editor ----------
/// Opens the message box's plan in the plan editor's page (ui/app/46-plan-editor-page.js), on
/// view `view`, or by default the one its unsaved work was kept on, else the one used last (as
/// forms, the builder, or as text with what can go into it beside it), its heading focused.
/// `how` says what it edits and who opened it (planEditorShow).
function openPlanEditor(view = null, how = {}) {
  const editor = $("#plan-editor-text");
  // What it kept unsaved, from before a reload or another tab, comes back (ui/app/47-plan-keep.js).
  const keptView = planDraftResume();
  const shown = view ?? keptView ?? planBuilder.view();
  // A draft's questions are about the plan the editor held: another plan in the composer drops them.
  if (editor.value !== $("#composer-input").value) showPlanDraftQuestions([]);
  editor.value = $("#composer-input").value;
  $("#plan-editor-error").textContent = "";
  planBuilder.reset();
  planEditorShow(shown, how);
  planBuilder.setView(shown, { focus: false });
  // Colored in the Text view (the layer hides with the text box in the other views).
  planLayer()?.on(editor, true);
  planSuggestions()?.on(editor, true, PLAN_SUGGEST_SOURCES);
  showPlanHint(editor, $("#plan-editor-text-hint"), true);
  editorTrack.sync();
  syncEditorModels();
  syncEditorKind();
  $("#plan-editor-h").focus();
  planDraftOpened();
}

/// Run plan in the plan editor: runs its plan whatever mode the message box is in (#2459:
/// after a page reload it is in Chat, whose Send would leave the plan in the box). It puts the
/// box in Plan, then sends it there (startEditorPlan). When the plan can't run now, the page
/// stays and says why. A lead's plan opened from its approval card: running it approves the
/// request. What sending it does, to wait for.
function runPlanEditor() {
  if (!planBuilder.ready() || !editorTrack.ready()) return null;
  if (developState.editing) return developRunEdited();
  const why = planEditorBlocked();
  $("#plan-editor-error").textContent = why;
  if (why) return null;
  $("#composer-input").value = $("#plan-editor-text").value;
  if (state.mode !== "plan") setComposerMode("plan");
  return startEditorPlan();
}

/// Sends the plan editor's plan, from the message box, its Run plan saying so meanwhile.
/// Started, the page closes and Tasks shows the new plan's card; not started, the page stays
/// and says so, under the message that says why. The plan started, or null.
async function startEditorPlan() {
  const error = $("#plan-editor-error");
  const run = $("#plan-editor-run");
  const restore = markBusy(run, "Starting…");
  let started = null;
  planDraftPass();
  try {
    started = await submitComposer();
  } finally {
    restore();
  }
  if (started?.plan == null) {
    planDraftState().passing = false;
    if (planEditorShown()) {
      error.textContent = "The plan didn't start: the message that showed says why.";
      run.focus();
    }
    return null;
  }
  // It left the message box as it started: the editor's copy goes too, and so do a draft's
  // questions about it.
  $("#plan-editor-text").value = "";
  showPlanDraftQuestions([]);
  planEditorToTasks(started.plan);
  return started;
}

/// Why the plan editor's plan can't run now, in words; "" when it can.
function planEditorBlocked() {
  if (!$("#plan-editor-text").value.trim()) return "Write a plan first: the editor is empty.";
  if (authLost) return "This page is signed out: sign in again to run the plan.";
  if (composerBusy) return "The message box is still sending: run the plan once it has sent.";
  return "";
}

// ---------- drafting a plan with a model ----------
let planDrafting = false;
const draftModelPicker = modelPicker("plan-draft-");
let draftListState = null;

function renderPlanDraftModels() {
  const provider = $("#plan-draft-provider").value;
  // A live update can arrive even before the options response.
  const lists = draftListState?.me === state.me ? draftListState?.options : state.me?.model_lists;
  const listing = lists?.listing?.includes(provider) ?? false;
  draftModelPicker.render(state.me ? [state.me] : [], provider, true, listing, planDraftDefaultsOn(provider));
  // Settings' Drafting plans lists the same models.
  if (typeof renderDraftDefaults === "function") renderDraftDefaults();
  const error = listing ? null : lists?.list_errors?.[provider];
  const hint = $("#plan-draft-list-error");
  const message = error ? `Couldn't list the models your account offers: ${error.match(/^.*/)[0]}` : "";
  if (hint.textContent !== message) hint.textContent = message;
  // Once read, the defaults follow the models and efforts this agent allows.
  if (planDraftDefaults.loading && planDraftDefaults.policy !== planDraftPolicy()) loadPlanDraftDefaults();
}

/** Plan drafting's own defaults and how long its drafts usually take (#4403), as the agent
 * last answered; null until it does. */
function planDraftDefaults() {
  return planDraftDefaults.now ?? null;
}

/** Those defaults for a draft on `provider`: the saved model is only for the one it was saved
 * for, and each allows its own efforts. */
function planDraftDefaultsOn(provider) {
  const defaults = planDraftDefaults();
  return defaults?.providers?.find((p) => p.provider === provider) ?? defaults;
}

/** What of this agent's settings those defaults depend on. */
function planDraftPolicy() {
  return JSON.stringify([state.me?.providers, state.me?.models]);
}

/** Reads those defaults and shows them. Resolves once the last read asked for has ended. */
function loadPlanDraftDefaults() {
  const read = async () => {
    let answer = null;
    try {
      answer = await api("/api/plans/draft/defaults");
    } catch {
      // Drafting works without them: a default entry sends no model or effort anyway.
    }
    // A later read, for newer settings, counts instead.
    if (planDraftDefaults.loading !== loading) return planDraftDefaults.loading;
    if (!answer) return undefined;
    planDraftDefaults.now = answer;
    renderPlanDraftModels();
    syncPlanDraftImages();
    return undefined;
  };
  planDraftDefaults.policy = planDraftPolicy();
  const loading = read();
  planDraftDefaults.loading = loading;
  return loading;
}

/// Opens the plan editor on Describe, where the profile's own model drafts the plan; `opener`
/// gets the focus back when it closes. `forSchedule`: opened from Schedule…, what it drafts is
/// for a schedule.
function openPlanDraft(opener = null, { forSchedule = false } = {}) {
  openPlanEditor("describe", { opener });
  setPlanDraftForSchedule(forSchedule);
}

/// Whether the plan editor was opened from Schedule… to draft a plan for a schedule: each draft
/// says so (`for_schedule`) until the editor closes.
function planDraftForSchedule() {
  return Boolean(planDraftForSchedule.on);
}

function setPlanDraftForSchedule(on) {
  planDraftForSchedule.on = on;
  const note = $("#plan-draft-for-schedule");
  if (note) note.hidden = !on;
}

/// Fills in the Describe view: the providers the profile is signed in to; the tracker's
/// repository, for the issue (a work item in Azure Boards needs no GitHub sign-in, #1891); and
/// "What should change?" when the editor holds a plan, under the questions the model's draft of
/// it left open (#2277), the first one not answered yet taking the focus.
async function showPlanDescribe({ focus = true } = {}) {
  const hasPlan = Boolean($("#plan-editor-text").value.trim());
  $("#plan-draft-note-field").hidden = !hasPlan;
  const asked = $("#plan-draft-questions");
  if (asked) asked.hidden = !hasPlan || !asked.querySelector("textarea");
  const fields = asked && !asked.hidden ? [...asked.querySelectorAll("textarea")] : [];
  $("#plan-draft-error").textContent = "";
  if (focus) (fields.find((f) => !f.value.trim()) ?? fields[0] ?? $(hasPlan ? "#plan-draft-note" : "#plan-draft-goal")).focus();
  const submit = $("#plan-draft-submit");
  submit.disabled = true;
  const me = state.me;
  const defaults = loadPlanDraftDefaults();
  let options;
  try {
    options = await api("/api/plans/draft");
  } catch (err) {
    $("#plan-draft-error").textContent = err.message;
    return;
  }
  // A draft started before them would show another model and effort than it runs at.
  await defaults;
  const select = $("#plan-draft-provider");
  const chosen = select.value;
  const providers = options.providers ?? [];
  draftListState = { me, options };
  select.replaceChildren(...providers.map(({ provider }) => el("option", {
    value: provider, text: providerLabel(provider),
  })));
  if (providers.some((p) => p.provider === chosen)) select.value = chosen;
  select.disabled = !providers.length;
  renderPlanDraftModels();
  submit.disabled = planDrafting || !providers.length;
  if (!providers.length) {
    $("#plan-draft-error").textContent = "Your profile isn't signed in to a provider whose model could write the plan: sign it in to Copilot, Claude or Codex first (proofkin auth login).";
  }
  showPlanDraftIssueHint();
  syncPlanDraftImages();
}

/** The images that go to the model that drafts the plan (#1401): made the first time, in place
 * of #plan-draft-images; null on a page without it. */
function planDraftImages() {
  if (planDraftImages.box) return planDraftImages.box;
  const slot = $("#plan-draft-images");
  if (!slot) return null;
  const box = imageAttacher("plan-draft-images", { attach: true });
  slot.replaceWith(box.node);
  box.watch($("#plan-draft-goal"));
  box.watch($("#plan-draft-note"));
  box.dropOn($("#plan-describe"));
  box.onSend(() => submitPlanDraft({ preventDefault() {} }), "Draft without images");
  box.note("They go to the model that drafts the plan, on every try.");
  // Another provider or model may not take them.
  $("#plan-describe").addEventListener("change", syncPlanDraftImages);
  planDraftImages.box = box;
  return box;
}

/** Asks whether the drafting model (the profile's own, on this agent) takes images: the one
 * picked, else drafting's default, which may not be the agent's default for tasks. */
function syncPlanDraftImages() {
  const box = planDraftImages();
  if (!box) return;
  const provider = $("#plan-draft-provider").value;
  const model = draftModelPicker.selected().model ?? planDraftDefaultsOn(provider)?.model;
  box.ask(provider ? `target=local&provider=${encodeURIComponent(provider)}${model ? `&model=${encodeURIComponent(model)}` : ""}` : null);
}

/** The hint under Describe's issue field: how to name an issue, or a work item in Azure Boards
 * (#1891), and what the model gets of the one named. */
function showPlanDraftIssueHint() {
  const options = draftListState?.options;
  if (!options) return;
  const typed = $("#plan-draft-issue").value.trim();
  const how = !options.github_signed_in
    ? "Use ado:organization/project#N for a work item in Azure Boards. Sign in to GitHub to name an issue."
    : options.tracker
      ? `Use #N in ${options.tracker}, owner/repo#N or its address for another repository, or ado:organization/project#N for a work item in Azure Boards.`
      : "Use owner/repo#N or the issue's address, or ado:organization/project#N for a work item in Azure Boards.";
  const item = planText.namedWorkItem(typed);
  const workItem = "The model gets the work item's title, description, acceptance criteria and discussion";
  const gets = item
    ? `${workItem}, read with the account of a repository you connected in ${item.organization}/${item.project}: it needs Work Items (Read) there.`
    : planText.namesBoards(typed) || (!typed && !options.github_signed_in) ? `${workItem}.`
      : draftTreeFor(typed) ? "The model gets the issue's text, its sub-issues and what they need." : "The model gets the issue's text.";
  $("#plan-draft-issue-hint").textContent = `${how} ${gets}`;
}

/// What the model says it is doing while it drafts (see `POST /api/plans/draft`).
function onPlanDraftProgress(line) {
  if (planDrafting && line) $("#plan-draft-status").textContent = `${line}…`;
}

/** How long a draft has run, in words: "45 s", "2 min 10 s". */
function planDraftTime(ms) {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return seconds < 60 ? `${seconds} s` : `${Math.floor(seconds / 60)} min ${seconds % 60} s`;
}

/** How long drafts at `effort` usually take, from the agent's `usual` times: "2 to 5 minutes";
 * "" when it has too few of them to say. */
function planDraftUsual(usual, effort) {
  const found = (usual ?? []).find((u) => u.effort === effort);
  if (!found || !(found.to_secs > 0)) return "";
  const range = (from, to, unit) => from === to ? `about ${nOf(to, unit)}` : `${from} to ${nOf(to, unit)}`;
  if (found.to_secs < 60) return range(Math.round(found.from_secs), Math.round(found.to_secs), "second");
  const to = Math.round(found.to_secs / 60);
  if (found.from_secs < 30) return `up to ${nOf(to, "minute")}`;
  return range(Math.round(found.from_secs / 60), to, "minute");
}

/** The draft under way (#4403), or null: its `id`, what aborts its request, when it started,
 * the effort it runs at, and `stopping`, the Stop under way. */
function planDraftRun() {
  return planDraftRun.now ?? null;
}

/** Shows how long `run` has taken, by the clock, as a hidden tab's timers run late. It isn't in
 * a live region: a screen reader must not say every second. */
function showPlanDraftElapsed(run) {
  const usual = planDraftUsual(planDraftDefaults()?.usual, run.effort);
  $("#plan-draft-elapsed").textContent = `Drafting for ${planDraftTime(Date.now() - run.started)}${
    usual ? ` · at ${run.effort} this usually takes ${usual}` : ""}`;
}

/** Shows a draft at `effort` as running, with Stop. */
function startPlanDraftRun(effort, images) {
  const run = {
    id: newIdempotencyKey(), controller: new AbortController(), started: Date.now(), effort, images,
    stopped: false, answered: false, stopping: null,
    letSubmit: markBusy($("#plan-draft-submit"), "Drafting…"), letStop: null, timer: null,
  };
  planDraftRun.now = run;
  planDrafting = true;
  images?.disable(true);
  $("#plan-draft-status").textContent = "Your profile's model is writing the plan…";
  showPlanDraftElapsed(run);
  $("#plan-draft-running").hidden = false;
  run.timer = setInterval(() => showPlanDraftElapsed(run), 1000);
  return run;
}

/** Ends `run` on the page, however it ended, saying `status`: a new draft can start. Nothing
 * once it has ended, so a stopped draft's late answer never ends the next one. */
function endPlanDraftRun(run, status = "") {
  if (planDraftRun() !== run) return;
  planDraftRun.now = null;
  planDrafting = false;
  clearInterval(run.timer);
  run.images?.disable(false);
  run.letSubmit();
  run.letStop?.();
  const button = $("#plan-draft-submit");
  button.disabled = $("#plan-draft-provider").disabled;
  button.textContent = "Draft plan";
  // Hiding Stop would drop the focus it has.
  if (document.activeElement === $("#plan-draft-stop")) button.focus();
  $("#plan-draft-running").hidden = true;
  $("#plan-draft-elapsed").textContent = "";
  $("#plan-draft-status").textContent = status;
}

/** Shows that `run` was stopped: the editor and the form keep their text, and the focus Stop
 * had goes to the field to go on from. `had`: the agent still had the draft. */
function planDraftStopped(run, had = true) {
  if (planDraftRun() !== run) return;
  run.stopped = true;
  // A click doesn't give a button the focus in every browser.
  const here = [$("#plan-draft-stop"), document.body, null].includes(document.activeElement);
  endPlanDraftRun(run, `${had ? "Drafting stopped." : "Drafting stopped: the agent no longer had this draft."} The editor and what you wrote here are as they were.`);
  run.controller.abort();
  if (here) $($("#plan-draft-note-field").hidden ? "#plan-draft-goal" : "#plan-draft-note").focus();
}

/** Stop: cancels the draft under way on the agent, then ends its request. When the agent can't
 * be asked, or doesn't have the draft and hasn't answered it, the draft goes on and stays shown
 * as running, to stop again. Resolves with whether it stopped. */
function stopPlanDraft() {
  const run = planDraftRun();
  const button = $("#plan-draft-stop");
  if (!run || buttonBusy(button)) return run?.stopping;
  const error = $("#plan-draft-error");
  error.textContent = "";
  run.letStop = markBusy(button, "Stopping…");
  run.stopping = (async () => {
    try {
      const { cancelled } = await api("/api/plans/draft/cancel", { method: "POST", body: JSON.stringify({ id: run.id }) });
      // Stop can reach the agent before the draft does, which would then still start.
      if (cancelled === false && !run.answered) {
        if (planDraftRun() === run) error.textContent = "The agent doesn't have this draft yet, so it isn't stopped. Press Stop again.";
        return false;
      }
      planDraftStopped(run, cancelled !== false);
      return true;
    } catch (err) {
      if (planDraftRun() === run && !run.answered) {
        error.textContent = `Couldn't stop the draft, so it is still running: ${err.message}`;
      }
      return false;
    } finally {
      run.letStop();
    }
  })();
  return run.stopping;
}

/** The agent's answer to `run`, asked with `body`; null once the draft was stopped, here or
 * elsewhere. An answer that comes while Stop is under way counts only if Stop fails. */
async function planDraftAnswer(run, body) {
  let drafted = null;
  let failure = null;
  try {
    drafted = await api("/api/plans/draft", {
      method: "POST", body: JSON.stringify({ id: run.id, ...body }), signal: run.controller.signal,
    });
  } catch (err) {
    failure = err;
  }
  run.answered = true;
  if (failure?.status === 409 && failure.body?.cancelled) planDraftStopped(run);
  if (run.stopped || await run.stopping) return null;
  if (failure) throw failure;
  return drafted;
}

/// Has the profile's model draft the plan the Describe view asks for, and puts it in the
/// editor, checked. It never runs it: Run plan stays the owner's click.
async function submitPlanDraft(e) {
  e.preventDefault();
  const button = $("#plan-draft-submit");
  if (planDrafting || button.disabled) return;
  const error = $("#plan-draft-error");
  error.textContent = "";
  // Another issue named, or none, since the session's last draft: a new session (#2894), so
  // nothing below sends the other issue's answers.
  planDraftIssueChanged();
  const editor = $("#plan-editor-text");
  const plan = editor.value.trim();
  const note = $("#plan-draft-note-field").hidden ? "" : $("#plan-draft-note").value.trim();
  // What the owner answered of the questions the last draft left open (#2277), and of the
  // questions of the drafting session's rounds before it (#2728), which every draft sends again.
  const answers = planDraftAnswers();
  const session = planDraftEarlier();
  const earlier = session.slice();
  const goal = $("#plan-draft-goal").value.trim();
  const issueInput = $("#plan-draft-issue");
  const issue = issueInput.value.trim();
  // An issue on GitHub, or a work item in Azure Boards (#1891), which needs no GitHub sign-in.
  const item = planText.namedWorkItem(issue);
  const reference = planText.namedIssue(issue) ?? planText.hostedIssue(issue);
  const refuse = (message) => {
    issueInput.setAttribute("aria-invalid", "true");
    error.textContent = message;
    issueInput.focus();
  };
  if (issue && planText.namesBoards(issue) && !item) {
    refuse("Name the work item as ado:organization/project#N, as its address on dev.azure.com names them.");
    return;
  }
  if (issue && !item && !reference) {
    refuse("Name the issue as #N, owner/repo#N or its address, or a work item in Azure Boards as ado:organization/project#N.");
    return;
  }
  if (reference && !draftListState?.options?.github_signed_in) {
    refuse("Sign in to GitHub to name an issue (Settings › GitHub and the tracker), or name a work item in Azure Boards as ado:organization/project#N.");
    return;
  }
  if (!goal && !issue && !note && !answers.length) {
    error.textContent = plan
      ? "Say what should change in the plan, or what a new plan should do."
      : "Say what the plan should do, or name an issue or a work item.";
    $(plan ? "#plan-draft-note" : "#plan-draft-goal").focus();
    return;
  }
  // A note, or answers to the draft's questions, have the plan in the editor changed; without
  // either, the draft replaces it.
  if (plan && !note && !answers.length && !(await confirmDialog({
    title: "Replace the plan in the editor?",
    body: "The model writes a new plan from what you said, in place of the one in the editor. To keep it and have it changed, say what should change instead.",
    confirm: "Replace the plan",
    irreversible: true,
  }))) return;
  const { model, effort } = draftModelPicker.selected();
  const images = planDraftImages();
  if (images?.blocked()) {
    images.point();
    return;
  }
  const sent = images?.payload() ?? [];
  const attachments = images?.attachments() ?? null;
  // What the drafter may offer to save as knowledge topics, each sendable again.
  const attached = images?.attachedItems() ?? [];
  const body = {
    goal,
    provider: $("#plan-draft-provider").value,
    model: model ?? undefined,
    effort: effort ?? undefined,
    ...(sent.length ? { images: sent } : {}),
    ...(attachments ? { attachments } : {}),
    ...(planDraftForSchedule() ? { for_schedule: true } : {}),
  };
  if (item) body.issue = planText.workItemRef(item);
  else if (reference) body.issue = planText.issueRef(reference);
  const tree = draftTreeFor(issue);
  if (tree) body.tree = tree;
  // The plan to change goes with what should change in it: the note, the answers, or both.
  if (note || answers.length) Object.assign(body, { plan }, note ? { note } : {}, answers.length ? { answers } : {});
  if (earlier.length) body.earlier_answers = earlier;
  const run = startPlanDraftRun(draftModelPicker.runsAt(), images);
  try {
    const drafted = await planDraftAnswer(run, body);
    if (!drafted) return;
    // An earlier Stop that failed.
    error.textContent = "";
    // The model wrote this plan: it no longer comes from a playbook.
    state.playbook = null;
    // The answers it got join the session's earlier ones, unless the editor closed or another
    // session started meanwhile, which ended that session; and its problems the editor's check
    // can't find stay with it, and the note that the answers before it went is done. The plan
    // and questions it shows belong to the issue (or goal) this draft was for (#2894); when a
    // break started another session while it ran, that session ended, so answers to them go
    // with no later draft.
    const ended = session !== planDraftEarlier();
    planDraftRemember(session, answers);
    if (!ended) {
      planDraftFlag(drafted, body);
      planDraftSessionNote("");
    }
    planDraftEarlier.owner = { issue: body.issue ?? "", goal, ended };
    showPlanDraftEarlier();
    editor.value = drafted.plan;
    editor.dispatchEvent(new Event("input", { bubbles: true }));
    $("#plan-draft-note").value = "";
    // What none of the goal, the issue and the owner's decisions settles, for the owner to
    // answer (#2277): an agent before them sends no list.
    const questions = drafted.questions ?? [];
    showPlanDraftQuestions(questions);
    const errors = drafted.problems.filter((p) => p.error).length;
    const tries = `${drafted.tries} ${drafted.tries === 1 ? "try" : "tries"}`;
    const asks = questions.length ? `, with ${nOf(questions.length, "question")} for you` : "";
    const answering = questions.length ? `answer ${questions.length === 1 ? "it" : "them"} to have it drafted again, or ` : "";
    // The agent ended the last try at its bound: the plan is the one from before it (#4403).
    const cutOff = drafted.problems.find((p) => p.code === "draft_cut_off");
    const result = (errors
      ? `The plan still has ${nOf(errors, "error")} after ${tries}${asks}: ${answering}fix them before you run it`
      : `Drafted in ${tries}${asks}: ${answering}review the plan, then run it`)
      + (cutOff ? `. ${cutOff.message}.` : "");
    // Said as the tracking choice names it: in Azure Boards for a run tracked there (#1891).
    const inBoards = planText.namesBoards(planText.trackerForPlan(drafted.plan, tracker)?.repo);
    const tracking = !drafted.untracked ? ""
      : inBoards
        ? " The draft doesn't track the run in Azure Boards (track: off): no work items, and no results there. To track it, pick New work item under Track in Azure Boards."
        : " The draft doesn't track the run on GitHub (track: off): no issues, and no results there. To track it, pick New issue under Track on GitHub.";
    toast(result + tracking, errors ? "error" : "");
    images?.sent();
    showPlanDraftOffers(drafted.offers ?? [], attached);
    if (questions.length) {
      // Describe stays, for the owner to answer them: the plan it drafted is in the editor, to
      // change with the answers (or a note) or to review in the other views.
      $("#plan-draft-note-field").hidden = false;
      $("#plan-draft-questions textarea")?.focus();
    } else planBuilder.setView(planBuilder.view());
  } catch (err) {
    // Images the agent refused: the box says so in its words, with Draft without images.
    if (images?.failed(err)) images.point();
    // The issue or work item the agent couldn't read: why, in its words, by the field.
    else if (err.body?.field === "issue") {
      refuse(`Couldn't read ${item ? `work item ${item.id} of ${item.organization}/${item.project}` : `issue ${body.issue}`}: ${err.message}`);
    } else showRequestError(error, err);
  } finally {
    endPlanDraftRun(run);
  }
}

/// The questions the last draft left open for the owner (POST /api/plans/draft's `questions`,
/// #2277), in Describe above What should change?, each with a field for its answer: the next
/// draft gets what is answered (planDraftAnswers), with the plan, as the owner's decisions.
/// They show while the editor holds a plan; none (a draft that asks nothing) hides them.
function showPlanDraftQuestions(questions) {
  const box = $("#plan-draft-questions");
  if (!box) return;
  $("#plan-draft-questions-list").replaceChildren(...questions.map((question, at) => {
    const id = `plan-draft-answer-${at}`;
    return el("div", { class: "field" },
      el("label", { for: id }, ...wholeWords(question)),
      el("textarea", {
        id, rows: 2, maxlength: 4000, "data-question": question, "aria-describedby": "plan-draft-questions-hint",
      }));
  }));
  box.hidden = !questions.length || !$("#plan-editor-text").value.trim();
  syncPlanDraftRestart();
}

/// The owner's answers to the questions Describe shows, as POST /api/plans/draft takes them
/// ({question, answer}, those answered only): none while they don't show.
function planDraftAnswers() {
  const box = $("#plan-draft-questions");
  if (!box || box.hidden) return [];
  return [...box.querySelectorAll("textarea")]
    .map((field) => ({ question: field.getAttribute("data-question"), answer: field.value.trim() }))
    .filter((a) => a.answer);
}

/// The questions and answers of the drafting session's earlier rounds (#2728), oldest first, as
/// POST /api/plans/draft takes them (`earlier_answers`, each {question, answer}): every draft
/// sends them all again, with the answers on show, so the model keeps each decision. A session
/// lasts while the plan editor shows, until a clear break starts another (planDraftStartOver,
/// #2894): they live in this page's memory only, never in the browser's storage or on the
/// agent, and go as it ends (endPlanDraftSession).
function planDraftEarlier() {
  planDraftEarlier.list ??= [];
  return planDraftEarlier.list;
}

/// Shows the session's earlier answers in Describe, folded under "Your earlier answers (N)"
/// below the questions on show; none hides them.
function showPlanDraftEarlier() {
  const box = $("#plan-draft-earlier");
  if (!box) return;
  const earlier = planDraftEarlier();
  box.hidden = !earlier.length;
  $("#plan-draft-earlier-summary").textContent = `Your earlier answers (${earlier.length})`;
  $("#plan-draft-earlier-list").replaceChildren(...earlier.map(({ question, answer }) => el("li", {},
    el("p", { class: "draft-earlier-q" }, ...wholeWords(question)),
    el("p", { class: "draft-earlier-a", text: answer }))));
  syncPlanDraftRestart();
}

/// The plan editor closed: its drafting session ends (#2728). The earlier answers, the
/// questions on show with what was typed in them, and the last draft's problems are forgotten,
/// so the editor opens next on a new session; the plan keeps its `// decision:` lines. A new
/// session started in the open editor (planDraftStartOver) ends the old one here too.
function endPlanDraftSession() {
  planDraftEarlier.list = [];
  planDraftEarlier.owner = null;
  planDraftGoalTyped.had = false;
  planDraftFlag.kept = null;
  planDraftSessionNote("");
  showPlanDraftQuestions([]);
  const box = $("#plan-draft-earlier");
  if (box) box.open = false;
  showPlanDraftEarlier();
}

/// What the drafting session's answers belong to (#2894): { issue, goal, ended } of its last
/// draft, `issue` as POST /api/plans/draft got it ("" for none), `ended` when a break ended
/// that draft's session while it ran, so answers to what it shows go with no later draft;
/// null before its first draft.
function planDraftOwner() {
  return planDraftEarlier.owner ?? null;
}

/// The issue or work item `typed` names, as a draft sends it ("#1", "owner/repo#1",
/// "host/owner/repo#1", "ado:organization/project#1"); "" for nothing typed, null for what
/// names none.
function planDraftIssueKey(typed) {
  const text = String(typed ?? "").trim();
  if (!text) return "";
  const item = planText.namedWorkItem(text);
  if (item) return planText.workItemRef(item);
  const reference = planText.namedIssue(text) ?? planText.hostedIssue(text);
  return reference ? planText.issueRef(reference) : null;
}

/// Starts a new drafting session in the open editor (#2894), on a clear break only: another
/// issue named, or none (planDraftIssueChanged), the goal emptied (planDraftGoalTyped), or
/// Start over. The session ends (endPlanDraftSession), so the next draft sends none of its
/// answers, nor What should change? with the plan it would change, and when it had any,
/// Describe says so until the next draft finishes; a break that leaves none behind keeps what
/// an earlier one said. Nothing to do before the session's first draft.
function planDraftStartOver() {
  const owner = planDraftOwner();
  if (!owner) return;
  const answered = planDraftEarlier().length > 0 || planDraftAnswers().length > 0;
  const said = $("#plan-draft-session-note")?.textContent ?? "";
  endPlanDraftSession();
  // The note asked to change the old session's plan: a new session drafts anew, so the next
  // draft sends neither that plan nor its `// decision:` lines (#2894).
  $("#plan-draft-note").value = "";
  planDraftSessionNote(!answered ? said : owner.issue
    ? `Your answers to the draft for ${owner.issue} aren't sent with this one`
    : "Your answers to the earlier draft aren't sent with this one");
}

/// Describe's line saying a new session left the earlier answers behind; "" empties it.
function planDraftSessionNote(text) {
  const line = $("#plan-draft-session-note");
  if (line && line.textContent !== text) line.textContent = text;
}

/// Describe's issue field changed, or Draft plan was pressed: naming another issue than the
/// session's drafts were for, or none when they named one, starts a new session, as anything
/// does once the last draft's session ended while it ran. What names no issue or work item,
/// such as a typo Draft plan refuses, keeps the session.
function planDraftIssueChanged() {
  const owner = planDraftOwner();
  if (!owner) return;
  const key = planDraftIssueKey($("#plan-draft-issue")?.value);
  if (key !== null && (owner.ended || key !== owner.issue)) planDraftStartOver();
}

/// The goal was typed in: emptied, after the session's last draft had one or words were typed
/// in it, it starts a new session; changing its words keeps the session's answers.
function planDraftGoalTyped() {
  const typed = Boolean($("#plan-draft-goal").value.trim());
  const had = planDraftGoalTyped.had || Boolean(planDraftOwner()?.goal);
  planDraftGoalTyped.had = typed;
  if (had && !typed) planDraftStartOver();
}

/// Start over shows while the session has answers or questions to leave behind.
function syncPlanDraftRestart() {
  const button = $("#plan-draft-restart");
  if (!button) return;
  const asked = Boolean($("#plan-draft-questions-list")?.querySelector("textarea"));
  const show = Boolean(planDraftOwner()) && (planDraftEarlier().length > 0 || asked);
  if (button.hidden === show) button.hidden = !show;
}

/// Start over: a new session, the goal focused for what the next draft should do.
function planDraftRestartClicked() {
  planDraftStartOver();
  $("#plan-draft-goal").focus();
}

/// Adds `answers`, the latest round's, to `session`, the drafting session's earlier answers, in
/// place: an earlier answer to the same question goes, as the agent drops it too, so each
/// question shows and goes once, with its latest answer.
function planDraftRemember(session, answers) {
  const same = (a, b) => a.question.trim().toLowerCase() === b.question.trim().toLowerCase();
  for (const answer of answers) {
    const at = session.findIndex((one) => same(one, answer));
    if (at >= 0) session.splice(at, 1);
    session.push(answer);
  }
}

/// A plan's `// decision:` lines, trimmed: the owner's decisions it states, which a redraft keeps.
function planDecisionLines(text) {
  return String(text ?? "").split("\n").map((line) => line.trim()).filter((line) => line.startsWith("// decision:"));
}

/// Keeps what the editor's check needs to say what a redraft (`drafted`, asked for with `body`)
/// dropped from the plan before it: the problems for its `// decision:` lines, and the revision
/// itself when it dropped other parts (#4030). Also that the draft was read as one for a
/// schedule, and so has no sign-offs and claims (#4486).
function planDraftFlag(drafted, body) {
  const problems = drafted.problems ?? [];
  planDraftFlag.kept = {
    problems: problems.filter((p) => p.code === "dropped_decision" || p.code === "read_as_for_schedule"),
    revision: body.plan && problems.some((p) => p.code === "dropped_part")
      ? {
        previous: body.plan, drafted: drafted.plan, note: body.note ?? "", answers: body.answers ?? [],
        ...(drafted.for_schedule ? { for_schedule: true } : {}),
      } : null,
  };
}

/// What the check of the plan editor's text sends besides it: the revision it came from, which
/// the agent compares the text with again, so each dropped part shows until it is restored.
function planDraftRevision(input) {
  const revision = input.id === "plan-editor-text" ? planDraftFlag.kept?.revision : null;
  return revision ? { revision } : {};
}

/// The plan editor's check `res` of `text`, with the last draft's problem for each
/// `// decision:` line it dropped (#2728) that `text` still lacks, and its notice that it was
/// read as one for a schedule: { ok, problems }.
function planDraftProblems(text, res) {
  const now = planDecisionLines(text);
  const added = (planDraftFlag.kept?.problems ?? []).filter((p) => !now.includes(String(p.details?.[0] ?? "").trim()));
  return { ok: res.ok && !added.some((p) => p.error), problems: [...res.problems, ...added] };
}

/// The drafter's offers (#1840) to save what was attached to the request as knowledge topics:
/// a step of the draft names each in `context=`, and gets it only once the owner saves it, with
/// the sharing they choose, or not at all if they decline. `attached` is what the request
/// carried, each sendable alone again (imageAttacher's attachedItems), so the agent reads it
/// again to save it (POST /api/attachments/topic).
function showPlanDraftOffers(offers, attached) {
  const region = $("#plan-draft-offers");
  if (!region) return;
  region.hidden = !offers.length;
  const used = new Set();
  region.replaceChildren(...offers.map((offer, at) => {
    const prefix = `plan-draft-offer-${at}`;
    const { source, name } = offer.attachment;
    const found = attached.findIndex((item, i) => !used.has(i) && item.told.source === source && item.told.name === name);
    if (found >= 0) used.add(found);
    const again = found >= 0 ? attached[found].again : null;
    const what = source === "link" ? "linked page" : "document";
    const scope = el("select", { id: `${prefix}-scope`, "aria-describedby": `${prefix}-scope-hint ${prefix}-error` },
      el("option", { value: "own", text: "Your own peers" }),
      el("option", { value: "any", text: "Any peer" }),
      el("option", { value: "private", text: "Private: no step gets it" }));
    const error = el("p", { class: "form-error", id: `${prefix}-error`, role: "alert" });
    const done = el("p", { class: "muted small", id: `${prefix}-status`, role: "status", tabindex: "-1" });
    const decline = el("button", { type: "button", class: "btn small", id: `${prefix}-decline` }, "Decline");
    const save = el("button", { type: "button", class: "btn small primary", id: `${prefix}-save`, disabled: !again }, "Save as topic");
    const fields = el("div", { class: "draft-offer-fields" },
      el("label", { class: "field" }, el("span", { text: "Sharing" }), scope,
        el("span", {
          class: "muted small", id: `${prefix}-scope-hint`,
          text: "Who plan steps may give it to. Microsoft 365 labels still apply on top.",
        })),
      error,
      el("div", { class: "form-actions" }, decline, save));
    const settle = (text) => {
      fields.remove();
      done.textContent = text;
      done.focus();
    };
    if (!again) error.textContent = `${name} isn't in the box any more: attach it again and draft again to save it.`;
    decline.addEventListener("click", () => settle(
      `Not saved. The steps that name context=${offer.topic} won't get it: remove that from them, or save a topic of that name before you run the plan.`));
    save.addEventListener("click", async () => {
      if (buttonBusy(save)) return;
      error.textContent = "";
      const restore = markBusy(save, "Saving…");
      const release = holdButtons([decline]);
      try {
        const saved = await api("/api/attachments/topic", {
          method: "POST",
          body: JSON.stringify({ attachments: again, topic: offer.topic, scope: scope.value }),
        });
        settle(`Saved as knowledge topic ${saved.topic}. The steps that name context=${saved.topic} get it within its sharing.`);
      } catch (err) {
        error.textContent = err.message;
        restore();
        release();
        scope.focus();
      }
    });
    return el("div", { class: "draft-offer", role: "group", "aria-labelledby": `${prefix}-h` },
      el("p", { class: "draft-offer-h", id: `${prefix}-h` },
        `Save the ${what} `, el("strong", { text: name }), " as knowledge topic ", el("code", { text: offer.topic }), "?"),
      el("p", { class: "muted small", text: `A step of the draft gets it with context=${offer.topic}, only once it is saved.` }),
      fields, done);
  }));
}

/// Makes a palette change in the plan editor (see ui/plan-text.js) and selects what
/// to type next.
function applyPlanEdit(change) {
  const editor = $("#plan-editor-text");
  editor.focus();
  if (change.error) {
    toast(change.error, "error");
    return;
  }
  editor.setRangeText(change.insert, change.from, change.to);
  editor.setSelectionRange(...change.select);
  editor.dispatchEvent(new Event("input", { bubbles: true }));
}

function renderPalette() {
  const editor = $("#plan-editor-text");
  const text = editor.value;
  const workers = state.peers.filter((p) => p.capabilities.length);
  const shares = workers.flatMap((p) => (p.shares ?? []).map((s) => ({ peer: p.name, ...s })));
  const firstShare = shares.find((s) => s.name !== "data");
  const defaults = {
    target: firstShare ? `@${firstShare.peer}:${firstShare.name}` : workers[0] ? `@${workers[0].name}` : "@peer:folder",
    check: firstShare?.checks?.[0],
  };
  // Changes are worked out on click, from the plan as it is then.
  const chip = (label, title, edit) => el("button", {
    type: "button", class: "insert", title, onclick: () => applyPlanEdit(edit(editor.value, editor.selectionStart)),
  }, label);
  const line = (label, what, title) => chip(label, title, (t, pos) => planText.addLine(t, pos, what, defaults));
  const part = (value, title, label = value) => chip(label, title, (t, pos) => planText.addPart(t, pos, value, defaults));
  const section = (title, hint, items) => items.length
    ? el("section", { class: "palette-section" }, el("h4", { text: title }),
      hint ? el("p", { class: "muted small", text: hint }) : null,
      el("div", { class: "chips" }, ...items))
    : null;
  const steps = planText.stepIds(text);
  const claims = planText.claimIds(text);
  const about = (name) => shares.find((s) => s.mcp_about?.[name])?.mcp_about?.[name];
  const sections = [
    section("Add a line", null, [
      line("Claim", "claim", "Something the run must prove (goes with the other claims)"),
      line("Step", "step", "A new step after the cursor's line: who does what, and how it is checked"),
      line("Sign-off", "signoff", "You sign off on the step at the cursor (or the last step); your answer is signed evidence"),
      // A run tracked in Azure Boards (#1891) works on no GitHub issue.
      tracker?.linked && !planText.namesBoards(planText.trackerForPlan(text, tracker)?.repo)
        ? line("Track on an issue", "track", "The run works on this issue of your tracker, its steps as sub-issues (type its number)") : null,
    ].filter(Boolean)),
    section("Who runs it", "Peers, the folders they share with you, and squads", [
      // A peer you show by another name is labeled with it, its real name, which goes in the
      // plan, in its tooltip (#1890).
      ...workers.flatMap((p) => {
        const shown = peerShown(p.name);
        const real = shown === p.name ? "" : ` (real name: ${p.name})`;
        return [
          part(`@${p.name}`, `${shown}, in its data folder${real}`, `@${shown}`),
          ...(p.shares ?? []).filter((s) => s.name !== "data").map((s) => {
            const target = `@${p.name}:${s.name}`;
            const label = `@${shown}:${s.name}`;
            return part(target, `${shown}'s folder ${folderChoiceLabel(s)}${real}`, s.repo ? `${label} (${s.repo})` : label);
          }),
        ];
      }),
      ...squadTargets(state.squads ?? [], workers).map(([value, label]) => part(value, label)),
      part("@workiq", "Your agent asks Microsoft 365 (Work IQ) itself: the answer is context, never proof"),
    ]),
    section("Checks and MCP servers", "What those folders' owners offer; workiq= searches your Microsoft 365 for the step's own words when it is sent", [
      ...[...new Set(shares.flatMap((s) => s.checks ?? []))].map((c) =>
        part(`verify=${c}`, `After the step, the peer's runtime runs its ${c} check`)),
      ...[...new Set(shares.flatMap((s) => s.mcp ?? []))].map((m) =>
        part(`mcp=${m}`, about(m) ? `${m}: ${about(m)}` : `Let the step use MCP server ${m}`)),
      ...planText.WORKIQ_SOURCES.map(([name, what]) => part(`workiq=${name}`, `Searches ${what}`)),
    ]),
    section("Agents", "A role the step takes, with its instructions, skills and MCP servers", (state.agents ?? []).map((a) =>
      part(`agent=${a.name}`, [a.description, a.skills.length ? `skills: ${a.skills.join(", ")}` : "", a.mcp.length ? `MCP servers: ${a.mcp.join(", ")}` : ""].filter(Boolean).join(" · ") || a.name))),
    section("Skills", "Instructions the step follows; pick several to combine them", (state.skills ?? []).map((s) =>
      part(`skill=${s.name}`, s.description || s.name))),
    section("Knowledge", "What agents learned, given to the step", (state.knowledge ?? []).map((k) =>
      part(`context=${k.name}`, `Give the step the topic ${k.name}`))),
    section("Order and options", null, [
      ...steps.map((id) => part(`after ${id}`, `Run once step ${id} is done`)),
      ...claims.map((id) => part(`claims=${id}`, `This step proves ${id}`)),
      part("attempts=3", "Retry a failing step with its failures, up to 3 times"),
      part("save=topic", "Save what the step learned under a knowledge topic (type its name)"),
    ]),
  ].filter(Boolean);
  $("#plan-palette").replaceChildren(...sections);
}

let editorTimer = null;
function onPlanEditorInput() {
  syncEditorModels();
  clearTimeout(editorTimer);
  const input = $("#plan-editor-text");
  const box = $("#plan-editor-check");
  const seq = pendingPlanCheck(box, input, input.value);
  editorTimer = setTimeout(() => {
    if (box.planCheckSeq === seq) checkPlan(input.value, box, input).catch(() => {});
    renderPalette();
  }, 600);
}

