// Proofkin web UI: the Inbox (#2192), the owner's alone. The Tasks pane's Inbox panel lists
// what people asked the owner for (GET /api/inbox): each request, where it was asked, its triage
// and why, and its state, those waiting for the owner first and those ignored folded apart. The
// owner can ignore one, have it triaged again, open it where it was asked and grade its triage
// (right or wrong kind, right or wrong repository), and sees how often triage was right, per
// kind. Nothing here acts on a request: those four are all the panel offers. Each connected
// repository's row (Settings › GitHub and the tracker) shows its Inbox settings, and Inbox
// settings changes them (PUT /api/inbox/repos); a connected repository with no linked folder
// here gets a row of its own there. A digital worker has no Inbox: the agent refuses it (403),
// and the page then shows none of it, saying nothing. Uses app.js's $, el, api, wholeWords,
// stamp, toast, showRequestError and externalLink. Plain JS; text only through textContent.
"use strict";

const inboxState = {
  /** GET /api/inbox's answer: { on, requests, counts, tallies }; null until it loads. */
  info: null,
  /** The last answer as text, so a refresh that changes nothing draws nothing. */
  shown: "",
  /** Why the Inbox couldn't be read, in the agent's words. */
  error: "",
  /** False once the agent said this profile has no Inbox (a digital worker's). */
  available: true,
  /** What a request's button waits on, by its id: "ignore" or "retriage". */
  busy: new Map(),
  /** A request's error, in the agent's words, by its id. */
  errors: new Map(),
  /** The open grade forms, by request id: { kind, repo } (true, false or null), busy, error. */
  grading: new Map(),
  /** Whether the ignored requests are shown. */
  ignoredOpen: false,
  /** The row's control focus goes back to once it is enabled again: { id, key }. */
  refocus: null,
  /** GET /api/inbox/repos's repositories, and why they couldn't be read. */
  repos: null,
  reposError: "",
  /** The repository the settings dialog edits, and the button that opened it. */
  editing: null,
  opener: null,
  /** Answers older than the last request are dropped. */
  seq: 0,
  reposSeq: 0,
};

/** Where requests stand, in the order the panel lists them, each with its chip. */
const INBOX_STATES = {
  waiting: { rank: 0, chip: "waiting", text: "Waits for you" },
  new: { rank: 1, chip: "waiting", text: "Not triaged yet" },
  triaged: { rank: 2, chip: "done", text: "Triaged" },
  ignored: { rank: 3, chip: "skipped", text: "Ignored" },
};

/** What each verdict says a request needs. */
const INBOX_VERDICTS = { act: "needs action", fyi: "for your information", none: "needs nothing" };

/** A tally's kind in words: triage named a kind, or else only its verdict. */
const INBOX_TALLY_KINDS = { act: "Needs action, no kind named", fyi: "For your information", none: "Needs nothing" };

/** Loads the Inbox into its panel. A digital worker's agent refuses it: the panel stays hidden,
 * and nothing says so. Another failure shows in the panel, in the agent's words. */
async function loadInbox() {
  const seq = ++inboxState.seq;
  try {
    const info = await api("/api/inbox");
    if (seq !== inboxState.seq) return;
    const failed = inboxState.error;
    inboxState.available = true;
    inboxState.error = "";
    const text = JSON.stringify(info);
    if (text === inboxState.shown && inboxState.info && !failed) return;
    inboxState.shown = text;
    inboxState.info = info;
  } catch (err) {
    if (seq !== inboxState.seq) return;
    if (err.status === 403) {
      inboxState.available = false;
      inboxState.info = null;
    } else {
      inboxState.error = `The Inbox can't be read: ${err.message}`;
    }
  }
  renderInbox();
}

/** The requests in the order the agent lists them: those waiting first, then those not triaged
 * yet, then the rest, then those ignored; each group asked last first. */
function inboxSorted(requests) {
  return [...requests].sort((a, b) => (INBOX_STATES[a.state]?.rank ?? 9) - (INBOX_STATES[b.state]?.rank ?? 9)
    || b.asked_ms - a.asked_ms);
}

/** Draws the panel from what the page knows. Focus that was in a request's row goes back to
 * the same control of its row drawn again, or to the panel's heading once that is gone; a
 * control disabled while its request runs gets it back once it is enabled again. */
function renderInbox() {
  const panel = $("#inbox-panel");
  if (!panel) return;
  const info = inboxState.info;
  const requests = info?.requests ?? [];
  panel.hidden = !inboxState.available || (!inboxState.error && (!info || (!info.on && !requests.length)));
  const active = document.activeElement;
  const row = panel.contains(active) ? active.closest("[data-request]") : null;
  const lost = active === document.body || !active?.isConnected;
  const kept = row ? { id: row.dataset.request, key: active.dataset.inboxFocus } : lost ? inboxState.refocus : null;
  inboxState.refocus = null;
  $("#inbox-error").textContent = inboxState.error;
  $("#inbox-off").hidden = !info || info.on;
  const sorted = inboxSorted(requests);
  const open = sorted.filter((r) => r.state !== "ignored");
  const ignored = sorted.filter((r) => r.state === "ignored");
  const waiting = requests.filter((r) => r.state === "waiting").length;
  $("#inbox-count").textContent = info ? `${waiting} waiting` : "";
  const list = $("#inbox-list");
  list.replaceChildren(...open.map(inboxRow));
  $("#inbox-empty").hidden = !info || requests.length > 0;
  const fold = $("#inbox-ignored");
  fold.hidden = !ignored.length;
  fold.open = inboxState.ignoredOpen && ignored.length > 0;
  $("#inbox-ignored-summary").textContent = `Ignored (${ignored.length})`;
  $("#inbox-ignored-list").replaceChildren(...ignored.map(inboxRow));
  renderInboxTallies(info?.tallies ?? {});
  if (!kept) return;
  const again = panel.querySelector(`[data-request="${kept.id}"]`);
  const hidden = !again || (fold.contains(again) && !fold.open);
  const target = hidden ? null
    : (kept.key && again.querySelector(`[data-inbox-focus="${kept.key}"]`)) || again.querySelector("button, a");
  if (target?.disabled) inboxState.refocus = kept;
  else (target ?? $("#inbox-h")).focus();
}

/** How often triage was right, per kind, by the owner's grades. */
function renderInboxTallies(tallies) {
  const kinds = Object.keys(tallies).sort();
  $("#inbox-tallies").replaceChildren(...(kinds.length ? kinds.map((kind) => {
    const t = tallies[kind];
    const percent = t.graded ? Math.round((t.right * 100) / t.graded) : 0;
    return el("li", {},
      el("strong", {}, ...wholeWords(INBOX_TALLY_KINDS[kind] ?? kind)),
      `: right ${percent}% of the time, ${t.right} of ${t.graded} (kind ${t.kind_right} of ${t.graded}, repository ${t.repo_right} of ${t.graded})`);
  }) : [el("li", { class: "empty muted small", text: "No grades yet. Grade a request's triage to see how often it is right, per kind." })]));
}

/** What triage `t` said, in a line: what it needs, its kind and repository, how sure, by
 * what and when. */
function inboxTriageWords(t) {
  const what = [INBOX_VERDICTS[t.verdict] ?? t.verdict, t.kind].filter(Boolean).join(", ");
  const by = t.by === "model" ? `by ${t.model ?? "your model"}` : "by Proofkin's rules";
  return `Triage: ${what}${t.repo ? ` in ${t.repo}` : ""}. ${t.confidence}% sure, ${by}, ${stamp(t.at_ms)}.`;
}

/** The status chip's words for `r`: one triaged before that waits to be triaged again says so. */
function inboxStateText(r) {
  if (r.state === "new" && r.triage) return "To triage again";
  return INBOX_STATES[r.state]?.text ?? r.state;
}

/** Request `r`'s row: what it is about and its state; who asked, where and when; its triage and
 * why, and the owner's grade; then Open, Ignore, Triage again and Grade…, and nothing else. */
function inboxRow(r) {
  const id = `inbox-${r.id}`;
  const busy = inboxState.busy.get(r.id);
  const t = r.triage;
  const look = INBOX_STATES[r.state] ?? INBOX_STATES.new;
  const place = r.places.reduce((last, p) => (!last || p.at_ms >= last.at_ms ? p : last), null);
  const meta = [
    r.from ? `From ${r.from}` : null,
    place ? `${place.source_name} in ${place.where}` : null,
    stamp(r.asked_ms),
    r.item_count > 1 ? `${r.item_count} messages` : null,
  ].filter(Boolean).join(" · ");
  const grading = inboxState.grading.get(r.id);
  const lines = t ? [
    el("p", { class: "small" }, ...wholeWords(inboxTriageWords(t))),
    t.why ? el("p", { class: "muted small" }, ...wholeWords(`Why: ${t.why}`)) : null,
    t.missing?.length ? el("p", { class: "muted small" }, ...wholeWords(`Missing: ${t.missing.join("; ")}`)) : null,
    t.current ? null : el("p", { class: "muted small", text: "Of an earlier version of the request: it is triaged again at the agent's next look." }),
    el("p", { class: "small" }, r.graded
      ? `Your grade: kind ${r.graded.kind_right ? "right" : "wrong"}, repository ${r.graded.repo_right ? "right" : "wrong"}.`
      : "Not graded yet."),
  ] : [el("p", { class: "muted small", text: "Not triaged yet: the agent triages it at its next look." })];
  const places = r.places.length > 1 ? el("details", { class: "inbox-places" },
    el("summary", { text: `Asked in ${r.places.length} places` }),
    el("ul", {}, ...r.places.map((p) => el("li", {},
      ...wholeWords(`${p.source_name} in ${p.where}, ${stamp(p.at_ms)}`),
      p.link ? [" ", externalLink(p.link, "Open", `Open it in ${p.source_name}`)] : null)))) : null;
  const button = (key, text, attrs) => el("button", {
    type: "button", class: "btn small", "data-inbox-focus": key, "aria-describedby": `${id}-title`, disabled: Boolean(busy), ...attrs,
  }, text);
  return el("li", { class: "task inbox-request", "data-request": r.id, "aria-labelledby": `${id}-title` },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", id: `${id}-title` }, ...wholeWords(r.headline || "No subject")),
      el("span", { class: `status ${look.chip}`, "data-wait": r.state === "waiting" ? "person" : null, text: inboxStateText(r) })),
    el("p", { class: "task-meta" }, ...wholeWords(meta)),
    ...lines,
    places,
    grading ? inboxGradeForm(r, grading) : null,
    el("p", { class: "form-error", id: `${id}-error`, role: "alert", text: inboxState.errors.get(r.id) ?? "" }),
    el("div", { class: "task-actions" },
      r.link ? externalLink(r.link, "Open", `Open it in ${r.places.find((p) => p.link === r.link)?.source_name ?? "its source"}`,
        { class: "btn small", "data-icon": "external", "data-inbox-focus": "open" }) : null,
      r.state === "ignored" ? null
        : button("ignore", busy === "ignore" ? "Ignoring…" : "Ignore", {
          title: "Leave it: it stays here, ignored, until you have it triaged again",
          onclick: () => inboxChange(r, "ignore"),
        }),
      button("retriage", busy === "retriage" ? "Asking…" : "Triage again", {
        "data-icon": "refresh", title: "Triage it again at the agent's next look",
        onclick: () => inboxChange(r, "retriage"),
      }),
      t ? button("grade", "Grade…", {
        "aria-expanded": grading ? "true" : "false", "aria-controls": `${id}-grade`,
        title: "Say whether its triage named the right kind and the right repository",
        onclick: () => inboxToggleGrade(r),
      }) : null));
}

/** Keeps request `r` as the agent answered it, with how often triage is right. */
function inboxKeep(answer) {
  const info = inboxState.info;
  if (!info) return;
  const r = answer.request;
  const listed = { ...r };
  delete listed.items;
  info.requests = info.requests.map((x) => (x.id === r.id ? listed : x));
  info.tallies = answer.tallies;
  const counts = {};
  for (const state of Object.keys(INBOX_STATES)) counts[state] = info.requests.filter((x) => x.state === state).length;
  info.counts = counts;
  inboxState.shown = JSON.stringify(info);
}

/** Ignores request `r`, or has it triaged again (`what`): the button says so while it waits,
 * and a refusal shows on its row in the agent's words. */
async function inboxChange(r, what) {
  if (inboxState.busy.has(r.id)) return;
  inboxState.busy.set(r.id, what);
  inboxState.errors.delete(r.id);
  renderInbox();
  try {
    const answer = await api(`/api/inbox/requests/${encodeURIComponent(r.id)}/${what}`, { method: "POST" });
    inboxKeep(answer);
    if (what === "ignore") inboxState.grading.delete(r.id);
  } catch (err) {
    inboxState.errors.set(r.id, err.message);
  } finally {
    inboxState.busy.delete(r.id);
    renderInbox();
  }
}

/** Opens request `r`'s grade form, with its grade if it has one, or closes it. */
function inboxToggleGrade(r) {
  if (inboxState.grading.has(r.id)) {
    if (!inboxState.grading.get(r.id).busy) inboxState.grading.delete(r.id);
  } else {
    inboxState.grading.set(r.id, {
      kind: r.graded ? r.graded.kind_right : null, repo: r.graded ? r.graded.repo_right : null, busy: false, error: "",
    });
  }
  renderInbox();
  const form = $(`#inbox-${r.id}-grade`);
  if (form) form.querySelector("input:checked, input")?.focus();
}

/** Request `r`'s grade form: was its triage's kind right, and its repository? Each a pair of
 * radios, then Cancel and Save grade. */
function inboxGradeForm(r, grading) {
  const id = `inbox-${r.id}`;
  const t = r.triage;
  const kindWords = t.kind ?? INBOX_VERDICTS[t.verdict] ?? t.verdict;
  const choice = (part, legend) => el("fieldset", { class: "field" },
    el("legend", {}, ...wholeWords(legend)),
    el("div", { class: "inbox-grade-choices" }, ...[[true, "Right"], [false, "Wrong"]].map(([right, text]) => {
      const input = el("input", {
        type: "radio", name: `${id}-${part}`, id: `${id}-${part}-${right ? "right" : "wrong"}`,
        "data-inbox-focus": `${part}-${right ? "right" : "wrong"}`, checked: grading[part] === right,
        disabled: grading.busy,
      });
      input.addEventListener("change", () => {
        if (input.checked) grading[part] = right;
      });
      return el("label", { class: "check", for: input.id }, input, el("span", { text }));
    })));
  const save = el("button", { type: "submit", class: "btn small primary", "data-icon": "save", "data-inbox-focus": "grade-save", disabled: grading.busy },
    grading.busy ? "Saving…" : "Save grade");
  const form = el("form", { class: "inbox-grade", id: `${id}-grade`, novalidate: true, "aria-label": `Grade the triage of: ${r.headline || "No subject"}` },
    choice("kind", `Its kind: ${kindWords}`),
    choice("repo", `Its repository: ${t.repo ?? "none named"}`),
    el("p", { class: "form-error", id: `${id}-grade-error`, role: "alert", text: grading.error }),
    el("div", { class: "form-actions" },
      el("button", {
        type: "button", class: "btn small", "data-inbox-focus": "grade-cancel", disabled: grading.busy,
        onclick: () => {
          inboxState.grading.delete(r.id);
          renderInbox();
          $(`#inbox-panel [data-request="${r.id}"] [data-inbox-focus="grade"]`)?.focus();
        },
      }, "Cancel"),
      save));
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    return inboxGrade(r);
  });
  return form;
}

/** Saves request `r`'s grade from its form: both parts must be chosen. Its button says
 * "Saving…" meanwhile; a refusal shows in the form in the agent's words, keeping the choices. */
async function inboxGrade(r) {
  const grading = inboxState.grading.get(r.id);
  if (!grading || grading.busy) return;
  const missing = grading.kind === null ? "kind" : grading.repo === null ? "repo" : null;
  if (missing) {
    grading.error = missing === "kind" ? "Say whether its kind was right." : "Say whether its repository was right.";
    renderInbox();
    $(`#inbox-${r.id}-${missing}-right`)?.focus();
    return;
  }
  grading.busy = true;
  grading.error = "";
  renderInbox();
  try {
    const answer = await api(`/api/inbox/requests/${encodeURIComponent(r.id)}/grade`, {
      method: "POST", body: JSON.stringify({ kind_right: grading.kind, repo_right: grading.repo }),
    });
    inboxKeep(answer);
    inboxState.grading.delete(r.id);
    renderInbox();
    $(`#inbox-panel [data-request="${r.id}"] [data-inbox-focus="grade"]`)?.focus();
  } catch (err) {
    grading.busy = false;
    grading.error = err.message;
    renderInbox();
  }
}

// ---------- each connected repository's Inbox settings ----------

/** Where `w` (a repository's work items) is, in words. */
function inboxWorkItemsWords(w) {
  if (!w) return "";
  if (w.kind === "github") return `issues of ${w.repo}`;
  const paths = w.area_paths?.length ? `, area paths ${w.area_paths.join(", ")}` : "";
  return `Azure Boards ${w.organization}/${w.project}${paths}`;
}

/** A Teams channel in words: its team and its name, or its ID while its name isn't known. */
function inboxChannelWords(c) {
  const channel = c.channel || c.channel_id || "";
  return c.team ? `${c.team}/${channel}` : channel;
}

/** Repository `repo`'s Inbox settings in a line. */
function inboxRepoWords(repo) {
  const parts = [repo.on ? "on" : "off"];
  if (!repo.connected) parts.push("not connected any more, so it isn't the Inbox's");
  if (repo.work) parts.push("a work repository");
  if (repo.description) parts.push(`“${repo.description}”`);
  const uses = inboxWorkItemsWords(repo.uses);
  if (uses) parts.push(`work items: ${uses}${repo.work_items ? "" : " (its own)"}`);
  if (repo.channels?.length) parts.push(`Teams channels: ${repo.channels.map(inboxChannelWords).join(", ")}`);
  if (repo.keywords?.length) parts.push(`keywords: ${repo.keywords.join(", ")}`);
  return `Inbox: ${parts.join(" · ")}`;
}

/** What a repository's row shows of its Inbox settings: the line, and Inbox settings while it
 * is connected (only a connected repository's change). */
function inboxRepoPart(repo) {
  return [
    el("p", { class: "small" }, ...wholeWords(inboxRepoWords(repo))),
    repo.connected ? el("button", {
      type: "button", class: "btn small", "data-icon": "settings", "data-inbox-settings": repo.name,
      "aria-label": `Inbox settings of ${repo.name}`,
      title: "Whether the Inbox reads requests about it, and what triage knows of it",
      onclick: (e) => openInboxRepo(repo.name, e.currentTarget),
    }, "Inbox settings") : null,
  ];
}

/** Shows each connected repository's Inbox settings on its row of the GitHub card: a linked
 * repository's row has a slot for it (data-inbox-repo, host/slug); the others get a row of
 * their own under the linked ones. With no Inbox (a digital worker's), none shows. */
function renderInboxRepos() {
  const box = $("#github");
  if (!box) return;
  const repos = inboxState.available ? inboxState.repos ?? [] : [];
  const placed = new Set();
  for (const slot of box.querySelectorAll("[data-inbox-repo]")) {
    const name = slot.dataset.inboxRepo.toLowerCase();
    const repo = repos.find((x) => x.name.toLowerCase() === name);
    if (repo) placed.add(repo.name);
    slot.replaceChildren(...(repo ? inboxRepoPart(repo) : []));
    slot.hidden = !repo;
  }
  const others = repos.filter((x) => !placed.has(x.name));
  const error = inboxState.available ? inboxState.reposError : "";
  let section = $("#inbox-other-repos");
  if (!others.length && !error) {
    section?.remove();
    return;
  }
  if (!section) section = el("section", { id: "inbox-other-repos", class: "inbox-other-repos", "aria-labelledby": "inbox-other-repos-h" });
  if (section.parentNode !== box) box.append(section);
  section.replaceChildren(
    el("h4", { id: "inbox-other-repos-h", text: "Connected repositories without a folder here" }),
    el("p", { class: "muted small", text: "Repositories you connected to an account that this agent hasn't linked: their Inbox settings." }),
    el("p", { class: "form-error", role: "alert", text: error }),
    ...others.map((repo) => el("div", { class: "repo", "data-inbox-row": repo.name },
      el("div", { class: "task-top" },
        el("span", { class: "task-title" }, ...wholeWords(repo.name)),
        repo.connected ? null : el("span", { class: "badge neutral", text: "Not connected" })),
      el("div", { class: "repo-inbox" }, ...inboxRepoPart(repo)))));
}

/** Loads each connected repository's Inbox settings and shows them on the rows. A digital
 * worker's agent refuses them: none shows, and nothing says so. */
async function loadInboxRepos() {
  const seq = ++inboxState.reposSeq;
  try {
    const answer = await api("/api/inbox/repos");
    if (seq !== inboxState.reposSeq) return;
    inboxState.available = true;
    inboxState.repos = answer.repos;
    inboxState.reposError = "";
  } catch (err) {
    if (seq !== inboxState.reposSeq) return;
    if (err.status === 403) inboxState.available = false;
    else inboxState.reposError = `The repositories' Inbox settings can't be read: ${err.message}`;
  }
  renderInboxRepos();
}

/** The GitHub card was drawn again (loadGithub): its rows get their Inbox settings at once,
 * as last known, then as the agent has them now. */
function inboxRepoRows() {
  renderInboxRepos();
  return loadInboxRepos();
}

/** The work items choice picked in the dialog. */
function inboxRepoItemsKind() {
  return document.querySelector('#inbox-repo-dialog input[name="inbox-repo-items"]:checked')?.value ?? "own";
}

/** Shows only the fields of the work items picked. */
function syncInboxRepoItems() {
  const kind = inboxRepoItemsKind();
  $("#inbox-repo-azure-fields").hidden = kind !== "azure-boards";
  $("#inbox-repo-github-fields").hidden = kind !== "github";
}

/** A Teams channel's row in the dialog: its team and its name, and Remove. The IDs it had go
 * with it while neither changes. */
function inboxChannelRow(channel = {}) {
  const team = el("input", { type: "text", value: channel.team ?? "", spellcheck: "false", autocomplete: "off", maxlength: "400", placeholder: "e.g. Platform…" });
  const name = el("input", { type: "text", value: channel.channel ?? "", spellcheck: "false", autocomplete: "off", maxlength: "400", placeholder: "e.g. General…" });
  for (const input of [team, name]) input.addEventListener("input", () => input.removeAttribute("aria-invalid"));
  const row = el("div", { class: "pair-row inbox-channel" },
    el("label", { class: "field" }, el("span", { text: "Team" }), team),
    el("label", { class: "field" }, el("span", { text: "Channel" }), name),
    el("button", {
      type: "button", class: "btn small", "data-icon": "trash", "aria-label": "Remove this channel",
      onclick: () => {
        row.remove();
        $("#inbox-repo-add-channel").focus();
      },
    }, "Remove"));
  row.channel = channel;
  row.inputs = { team, name };
  return row;
}

/** Opens Inbox settings for connected repository `name`, from `opener`. */
function openInboxRepo(name, opener) {
  const repo = inboxState.repos?.find((x) => x.name === name);
  if (!repo) return;
  inboxState.editing = repo;
  inboxState.opener = opener;
  $("#inbox-repo-h").replaceChildren(...wholeWords(`Inbox settings of ${repo.name}`));
  $("#inbox-repo-on").checked = repo.on;
  $("#inbox-repo-work").checked = repo.work;
  $("#inbox-repo-description").value = repo.description ?? "";
  $("#inbox-repo-keywords").value = (repo.keywords ?? []).join(", ");
  const set = repo.work_items;
  const kind = set?.kind ?? "own";
  for (const radio of document.querySelectorAll('#inbox-repo-dialog input[name="inbox-repo-items"]')) radio.checked = radio.value === kind;
  const own = repo.work_items ? null : repo.uses;
  $("#inbox-repo-items-own-text").textContent = own
    ? `Its own: ${inboxWorkItemsWords(own)}`
    : "Its own: its project's Azure Boards on Azure Repos, its issues on GitHub";
  const azure = set?.kind === "azure-boards" ? set : own?.kind === "azure-boards" ? own : {};
  $("#inbox-repo-organization").value = azure.organization ?? "";
  $("#inbox-repo-project").value = azure.project ?? "";
  $("#inbox-repo-area-paths").value = (set?.kind === "azure-boards" ? set.area_paths ?? [] : []).join("\n");
  $("#inbox-repo-github").value = set?.kind === "github" ? set.repo : "";
  $("#inbox-repo-channels").replaceChildren(...(repo.channels ?? []).map((c) => inboxChannelRow(c)));
  $("#inbox-repo-error").textContent = "";
  for (const input of document.querySelectorAll("#inbox-repo-dialog [aria-invalid]")) input.removeAttribute("aria-invalid");
  syncInboxRepoItems();
  $("#inbox-repo-dialog").showModal();
  $("#inbox-repo-on").focus();
}

/** Says what is wrong with `input` in the dialog, and goes to it. */
function inboxRepoInvalid(message, input) {
  $("#inbox-repo-error").textContent = message;
  input.setAttribute("aria-invalid", "true");
  input.focus();
  return null;
}

/** The settings the dialog asks for, as PUT /api/inbox/repos takes them; null when one is
 * missing or isn't one, said in the dialog. */
function inboxRepoBody() {
  const repo = inboxState.editing;
  const kind = inboxRepoItemsKind();
  let workItems = null;
  if (kind === "azure-boards") {
    const organization = $("#inbox-repo-organization").value.trim();
    const project = $("#inbox-repo-project").value.trim();
    if (!organization) return inboxRepoInvalid("Name the Azure DevOps organization of its work items.", $("#inbox-repo-organization"));
    if (!project) return inboxRepoInvalid("Name the Azure Boards project of its work items.", $("#inbox-repo-project"));
    const areaPaths = $("#inbox-repo-area-paths").value.split("\n").map((p) => p.trim()).filter(Boolean);
    workItems = { kind, organization, project, area_paths: areaPaths };
  } else if (kind === "github") {
    const slug = $("#inbox-repo-github").value.trim();
    if (!/^[\w.-]+\/[\w.-]+$/.test(slug)) return inboxRepoInvalid("Name the GitHub repository of its issues as owner/repo.", $("#inbox-repo-github"));
    workItems = { kind, repo: slug };
  }
  const channels = [];
  for (const row of $("#inbox-repo-channels").children) {
    const team = row.inputs.team.value.trim();
    const channel = row.inputs.name.value.trim();
    if (!team && !channel) continue;
    const same = team === (row.channel.team ?? "") && channel === (row.channel.channel ?? "");
    if (!channel && !(same && row.channel.channel_id)) return inboxRepoInvalid("Name the channel, or remove its row.", row.inputs.name);
    const kept = { team, channel };
    if (same && row.channel.team_id) kept.team_id = row.channel.team_id;
    if (same && row.channel.channel_id) kept.channel_id = row.channel.channel_id;
    channels.push(kept);
  }
  return {
    repo: repo.name,
    on: $("#inbox-repo-on").checked,
    work: $("#inbox-repo-work").checked,
    description: $("#inbox-repo-description").value.trim(),
    work_items: workItems,
    channels,
    keywords: $("#inbox-repo-keywords").value.split(",").map((k) => k.trim()).filter(Boolean),
  };
}

/** Saves the dialog's settings: Save changes says "Saving…" meanwhile; a refusal shows in the
 * dialog in the agent's words, keeping what was typed. Saved, the rows and the panel show them. */
async function submitInboxRepo(e) {
  e.preventDefault();
  const save = $("#inbox-repo-save");
  if (!inboxState.editing || save.disabled) return;
  $("#inbox-repo-error").textContent = "";
  for (const input of document.querySelectorAll("#inbox-repo-dialog [aria-invalid]")) input.removeAttribute("aria-invalid");
  const body = inboxRepoBody();
  if (!body) return;
  save.disabled = true;
  save.textContent = "Saving…";
  try {
    const answer = await api("/api/inbox/repos", { method: "PUT", body: JSON.stringify(body) });
    inboxState.repos = answer.repos;
    renderInboxRepos();
    $("#inbox-repo-dialog").close();
    toast(`Saved the Inbox settings of ${body.repo}`);
    loadInbox();
  } catch (err) {
    showRequestError($("#inbox-repo-error"), err);
  } finally {
    save.disabled = false;
    save.textContent = "Save changes";
  }
}

/** Wires the panel's fold and the settings dialog (guarded with the page's other dialogs). */
function initInbox() {
  const fold = $("#inbox-ignored");
  fold.addEventListener("toggle", () => {
    if (!fold.hidden) inboxState.ignoredOpen = fold.open;
  });
  $("#inbox-repo-form").addEventListener("submit", submitInboxRepo);
  $("#inbox-repo-cancel").addEventListener("click", () => $("#inbox-repo-dialog").close());
  $("#inbox-repo-add-channel").addEventListener("click", () => {
    const row = inboxChannelRow();
    $("#inbox-repo-channels").append(row);
    row.inputs.team.focus();
  });
  for (const radio of document.querySelectorAll('#inbox-repo-dialog input[name="inbox-repo-items"]')) {
    radio.addEventListener("change", syncInboxRepoItems);
  }
  for (const id of ["#inbox-repo-organization", "#inbox-repo-project", "#inbox-repo-github"]) {
    $(id).addEventListener("input", (e) => e.target.removeAttribute("aria-invalid"));
  }
  // Back to the button that opened it: drawn again meanwhile, found by its repository.
  $("#inbox-repo-dialog").addEventListener("close", () => {
    const name = inboxState.editing?.name;
    inboxState.editing = null;
    const opener = inboxState.opener?.isConnected ? inboxState.opener
      : [...document.querySelectorAll("#github [data-inbox-settings]")].find((b) => b.dataset.inboxSettings === name);
    opener?.focus();
  });
}
