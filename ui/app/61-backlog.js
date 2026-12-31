// Board items > Backlog. A status read visits GitHub and can start planning clocks.
// Read on demand; only the countdowns tick while the dialog is open.
function backlogPath(repo, suffix = "") {
  return `/api/tracker/backlog${suffix}${repo ? `?repo=${encodeURIComponent(repo)}` : ""}`;
}

function wireBacklog() {
  const dialog = $("#backlog-dialog");
  $("#backlog-close").addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => {
    clearInterval(dialog.clock);
    dialog.read?.abort();
    dialog.run = null;
  });
  $("#backlog-repo").addEventListener("input", () => {
    dialog.read?.abort();
    dialog.run = null;
    clearInterval(dialog.clock);
    $("#backlog-run").hidden = true;
    $("#backlog-error").textContent = "";
    $("#backlog-status").textContent = "Refresh to load this repository.";
  });
  $("#backlog-repo-form").addEventListener("submit", (event) => {
    event.preventDefault();
    if (buttonBusy($("#backlog-refresh")) || buttonBusy($("#backlog-pause"))) return;
    const repo = $("#backlog-repo").value.trim();
    if (!formReady(event.target, () => [{
      field: "backlog-repo", text: planText.validTrackerRepo($("#backlog-repo").value.trim()) ? "" : "Enter owner/repo.",
    }])) return;
    return readBacklog(repo);
  });
  $("#backlog-settings").addEventListener("click", () => openBacklogSettings(dialog.run));
  $("#backlog-pause").addEventListener("click", () => {
    const run = dialog.run;
    const paused = !run.settings.paused;
    return changeBacklog(run, { paused }, $("#backlog-pause"), paused ? "Pausing…" : "Resuming…", $("#backlog-error"));
  });
  $("#backlog-find").addEventListener("submit", (event) => {
    event.preventDefault();
    if (buttonBusy($("#backlog-refresh"))) return;
    const issue = () => planText.namedIssue($("#backlog-number").value.trim());
    if (!formReady(event.target, () => [{
      field: "backlog-number", text: issue() && !issue().repo ? "" : "Enter a positive issue number.",
    }])) return;
    openBacklogItem(dialog.run, issue().number);
  });
}

function openBacklog(repo = trackerBoard?.repo ?? "", number = null) {
  const dialog = prepareDialog("#backlog-dialog");
  drawFormProblems($("#backlog-repo-form"), []);
  drawFormProblems($("#backlog-find"), []);
  $("#backlog-repo").value = repo;
  $("#backlog-number").value = "";
  $("#backlog-run").hidden = true;
  dialog.showModal();
  $("#backlog-close").focus();
  return readBacklog(repo, number);
}

async function readBacklog(repo, number = null) {
  const dialog = $("#backlog-dialog");
  dialog.read?.abort();
  const read = new AbortController();
  dialog.read = read;
  clearInterval(dialog.clock);
  const status = $("#backlog-status");
  const error = $("#backlog-error");
  error.textContent = "";
  status.textContent = "Reading the backlog…";
  const button = $("#backlog-refresh");
  const finish = markBusy(button, "Refreshing…");
  const release = holdButtons([...$("#backlog-run").querySelectorAll("button")]);
  const restore = () => {
    read.signal.removeEventListener("abort", restore);
    finish();
    release();
  };
  read.signal.addEventListener("abort", restore, { once: true });
  try {
    const run = await api(backlogPath(repo), { signal: read.signal });
    if (read.signal.aborted || !dialog.open) return;
    if (dialog.run?.repo !== run.repo) {
      $("#backlog-number").value = "";
      drawFormProblems($("#backlog-find"), []);
    }
    dialog.run = run;
    $("#backlog-repo").value = run.repo;
    $("#backlog-run").hidden = false;
    showBacklog(run);
    if (number != null) openBacklogItem(run, number);
  } catch (err) {
    if (read.signal.aborted) return;
    if (dialog.run) {
      showBacklog(dialog.run);
      status.append(" · Could not refresh the lists. Showing the last status.");
    } else status.textContent = "";
    showRequestError(error, err);
  } finally {
    if (!read.signal.aborted) restore();
  }
}

function showBacklog(run) {
  const { repo, settings, current, awaiting_release, next, waiting } = run;
  const pause = $("#backlog-pause");
  pause.hidden = !settings.enabled;
  pause.textContent = settings.paused ? "Resume" : "Pause";
  pause.setAttribute("data-icon", settings.paused ? "run" : "pause");
  const state = !settings.enabled ? "Off" : settings.paused ? "Paused" : "On";
  $("#backlog-status").textContent = `${repo} · ${state} · Up to ${settings.set_size} per set`;
  $("#backlog-current").textContent = (current.map((n) => `#${n}`).join(", ") || "None")
    + (awaiting_release ? " · Waiting for the release" : "");
  const clocks = [];
  function row(item) {
    const why = el("span", { class: "muted small" });
    const deadline = item.until_unix == null ? null : stamp(item.until_unix * 1000);
    const update = () => { why.textContent = backlogReason(item, deadline); };
    update();
    if (item.until_unix != null) clocks.push(update);
    return el("li", {}, el("div", { class: "tracker-suggestion-head" },
      el("span", { class: "tracker-suggestion-title" }, ...wholeWords(`#${item.number} ${item.title}`)),
      el("button", {
        type: "button", class: "btn small", "data-icon": "edit", "aria-haspopup": "dialog",
        "aria-label": `Plan and blockers… for #${item.number}`, "data-issue": item.number,
        onclick: () => openBacklogItem(run, item.number),
      }, "Plan and blockers…")), why);
  }
  const focused = document.activeElement?.closest("#backlog-run") && document.activeElement.getAttribute("data-issue");
  for (const [list, items] of [[$("#backlog-next"), next], [$("#backlog-waiting"), waiting]]) {
    list.replaceChildren(...(items.length ? items.map(row) : [el("li", { class: "muted small", text: "None" })]));
  }
  if (focused) ($(`#backlog-run [data-issue="${focused}"]`) ?? $("#backlog-number")).focus();
  if (clocks.length) $("#backlog-dialog").clock = setInterval(() => clocks.forEach((tick) => tick()), 1000);
}

function backlogReason(item, until) {
  if (item.action === "start") return "Start the approved plan";
  if (item.action === "draft") return "Draft a plan";
  const timeLeft = () => {
    const left = item.until_unix * 1000 - Date.now();
    return left > 0 ? `${duration(left)} left (until ${until})` : "time elapsed; refresh for status";
  };
  switch (item.reason) {
    case "off": return "Backlog is off";
    case "paused": return "Backlog is paused";
    case "blocked_by": return `Blocked by ${item.issues.map(planText.issueRef).join(", ")}`;
    case "person": return "Waiting for a person to plan · "
      + (item.until_unix == null ? "no deadline, automatic drafting is off" : timeLeft());
    case "approval": return "Waiting for approval of the saved plan";
    case "drafting": return "Drafting a plan now";
    case "draft_refused": return `Draft refused: ${item.why}`;
    case "set": return "Waiting for a place in the set";
    case "combined": return `Combined plan needs ${item.items} places in the set`;
    case "release": return "Waiting for the release";
    case "gap": return `Gap between starts · ${timeLeft()}`;
    default: return `Waiting: ${item.reason}`;
  }
}

async function changeBacklog(run, change, button, label, error) {
  const dialog = $("#backlog-dialog");
  const settings = $("#backlog-settings-dialog");
  const editing = settings.open;
  if (buttonBusy(button)) return;
  const release = holdButtons([$("#backlog-refresh"), $("#backlog-settings"), ...(editing ? [$("#backlog-pause")] : [])]);
  const fields = editing ? [...settings.querySelectorAll("input, select")] : [$("#backlog-repo")];
  for (const field of fields) field.disabled = true;
  error.textContent = "";
  let saved;
  try {
    saved = await busyButton(button, label, () => api(backlogPath(run.repo), {
      method: "PUT", body: JSON.stringify(change),
    }));
  } catch (err) {
    if (dialog.run === run) showRequestError(editing && !settings.open ? $("#backlog-error") : error, err);
    return;
  } finally {
    for (const field of fields) field.disabled = false;
    release();
  }
  if (dialog.run !== run) return;
  run.settings = saved.settings;
  if (editing && settings.open) settings.close();
  return readBacklog(run.repo);
}

function openBacklogSettings(run) {
  const dialog = prepareDialog("#backlog-settings-dialog");
  const s = run.settings;
  $("#backlog-settings-h").textContent = `Backlog settings for ${run.repo}`;
  $("#backlog-enabled").checked = s.enabled;
  $("#backlog-order").value = s.order;
  $("#backlog-manual").value = s.manual.join(", ");
  $("#backlog-first").value = s.next.join(", ");
  $("#backlog-size").value = String(s.set_size);
  $("#backlog-gap").value = String(s.gap_secs);
  $("#backlog-release").checked = s.wait_for_release;
  $("#backlog-grace").value = String(s.grace_secs);
  $("#backlog-draft").checked = s.auto_draft;
  $("#backlog-settings-error").textContent = "";
  const form = $("#backlog-settings-form");
  drawFormProblems(form, []);
  dialog.hasUnsavedChanges = () => Object.keys(backlogEdit(s).change).length > 0;
  updateBacklogFields();
  dialog.showModal();
  $("#backlog-enabled").focus();
}

function updateBacklogFields() {
  $("#backlog-manual-field").hidden = $("#backlog-order").value !== "manual";
  $("#backlog-settings-note").textContent = $("#backlog-settings-dialog").hasUnsavedChanges?.() ? "Unsaved changes" : "";
}

// Only send fields the owner changed. In particular, editing the order must not
// lift a pause made in the CLI since this dialog opened.
function backlogEdit(settings) {
  const problems = [];
  function list(field) {
    const value = $(field).value.trim();
    if (!value) return [];
    const issues = value.split(/[\s,;]+/).map(planText.namedIssue);
    if (issues.some((i) => !i || i.repo)) {
      problems.push({ field: $(field), text: "Enter issue numbers such as 7, 8." });
      return null;
    }
    return issues.map((i) => i.number);
  }
  function number(field, min = 0, max = Number.MAX_SAFE_INTEGER) {
    const value = $(field).value;
    const n = Number(value);
    if (!value || !Number.isSafeInteger(n) || n < min || n > max) {
      problems.push({ field: $(field), text: min ? "Enter a whole number from 1 to 10." : "Enter a whole number of seconds, 0 or more." });
      return null;
    }
    return n;
  }
  const order = $("#backlog-order").value;
  const change = {
    enabled: $("#backlog-enabled").checked, order, next: list("#backlog-first"),
    manual: order === "manual" ? list("#backlog-manual") : settings.manual,
    set_size: number("#backlog-size", 1, 10), gap_secs: number("#backlog-gap"),
    wait_for_release: $("#backlog-release").checked, grace_secs: number("#backlog-grace"),
    auto_draft: $("#backlog-draft").checked,
  };
  for (const key of Object.keys(change)) {
    if (JSON.stringify(change[key]) === JSON.stringify(settings[key])) delete change[key];
  }
  return { problems, change };
}

function wireBacklogSettings() {
  const dialog = $("#backlog-settings-dialog");
  const form = $("#backlog-settings-form");
  $("#backlog-settings-cancel").addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => { delete dialog.hasUnsavedChanges; });
  form.addEventListener("input", updateBacklogFields);
  form.addEventListener("change", updateBacklogFields);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const run = $("#backlog-dialog").run;
    if (!formReady(form, () => backlogEdit(run.settings).problems)) return;
    const { change } = backlogEdit(run.settings);
    if (!Object.keys(change).length) return dialog.close();
    return changeBacklog(run, change, $("#backlog-save"), "Saving…", $("#backlog-settings-error"));
  });
}

function openBacklogItem(run, number) {
  const dialog = prepareDialog("#backlog-item-dialog");
  const wait = run.waiting.find((w) => w.number === number);
  const blockers = wait?.issues?.map(planText.issueRef) ?? [];
  dialog.item = { run, repo: run.repo, number };
  $("#backlog-item-h").textContent = `Plan and blockers for ${run.repo}#${number}`;
  $("#backlog-blockers").textContent = blockers.length ? `Open blockers: ${blockers.join(", ")}` : "";
  $("#backlog-blocker").value = "";
  $("#backlog-blocker").readOnly = false;
  $("#backlog-blocker-error").textContent = "";
  drawFormProblems($("#backlog-blocker-form"), []);
  $("#backlog-plan").value = "";
  $("#backlog-plan-retry").hidden = true;
  delete $("#backlog-plan-form").hasUnsavedChanges;
  dialog.showModal();
  $("#backlog-blocker").focus();
  return readBacklogPlan(dialog.item);
}

function wireBacklogItem() {
  const dialog = $("#backlog-item-dialog");
  $("#backlog-item-cancel").addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => {
    const item = dialog.item;
    dialog.item = null;
    if (item?.changed && $("#backlog-dialog").run === item.run) readBacklog(item.repo);
  });
  $("#backlog-blocker-form").addEventListener("submit", changeBacklogBlocker);
  $("#backlog-plan-retry").addEventListener("click", () => readBacklogPlan(dialog.item));
  $("#backlog-plan").addEventListener("input", () => {
    $("#backlog-plan-error").textContent = "";
    showBacklogPlan(dialog.item);
  });
  $("#backlog-plan-form").addEventListener("submit", (event) => {
    event.preventDefault();
    return saveBacklogPlan(dialog.item, false);
  });
  $("#backlog-approve").addEventListener("click", () => saveBacklogPlan(dialog.item, true));
}

async function changeBacklogBlocker(event) {
  event.preventDefault();
  const dialog = $("#backlog-item-dialog");
  const item = dialog.item;
  const field = $("#backlog-blocker");
  const error = $("#backlog-blocker-error");
  if (item.changing) return;
  error.textContent = "";
  if (!formReady(event.target, () => [{
    field, text: planText.namedIssue(field.value.trim()) ? "" : "Enter an issue such as #8 or owner/repo#8.",
  }])) return;
  const issue = planText.namedIssue(field.value.trim());
  const blocker = issue.repo ? { repo: issue.repo, number: issue.number } : issue.number;
  const ref = planText.issueRef(issue);
  const blocked = event.submitter !== $("#backlog-remove");
  const ok = await confirmDialog({
    title: blocked ? `Add blocker ${ref}?` : `Remove blocker ${ref}?`,
    body: `This changes the blocked-by issues of ${item.repo}#${item.number} on GitHub. `
      + (blocked ? `It must wait until ${ref} closes.` : `It no longer has to wait for ${ref}.`),
    confirm: blocked ? "Add blocker" : "Remove blocker", irreversible: true,
  });
  if (!ok || dialog.item !== item) return;
  item.changing = true;
  const release = holdButtons([$(blocked ? "#backlog-remove" : "#backlog-add")]);
  field.readOnly = true;
  try {
    await busyButton(event.submitter ?? $("#backlog-add"), blocked ? "Adding…" : "Removing…",
      () => api(backlogPath(item.repo, `/${item.number}/blocked-by`), {
        method: "PUT", body: JSON.stringify({ blocker, blocked }),
      }));
    if (dialog.item !== item) return;
    item.changed = true;
    field.value = "";
    $("#backlog-blockers").textContent = `${blocked ? "Added" : "Removed"} blocker ${ref} on GitHub.`;
    if (trackerBoard?.repo === item.repo && $("#tracker-items-dialog").open) loadTrackerItems();
  } catch (err) {
    if (dialog.item === item) showRequestError(error, err);
  } finally {
    release();
    item.changing = false;
    if (dialog.item === item) field.readOnly = false;
  }
}

async function readBacklogPlan(item) {
  const dialog = $("#backlog-item-dialog");
  const input = $("#backlog-plan");
  input.readOnly = true;
  $("#backlog-plan-status").textContent = "Reading the plan…";
  $("#backlog-findings").replaceChildren();
  $("#backlog-plan-error").textContent = "";
  const retry = $("#backlog-plan-retry");
  const restore = retry.hidden ? null : markBusy(retry, "Reading…");
  $("#backlog-plan-save").hidden = true;
  $("#backlog-approve").hidden = true;
  try {
    const { plan } = await api(backlogPath(item.repo, `/${item.number}/plan`));
    if (dialog.item !== item) return;
    if (document.activeElement === retry) input.focus();
    retry.hidden = true;
    item.plan = plan;
    input.value = plan?.text ?? "";
    // A textarea normalizes CRLF. Approval sends the exact text the server returned.
    item.shown = input.value;
    input.readOnly = false;
    $("#backlog-plan-form").hasUnsavedChanges = () => input.value !== item.shown;
    showBacklogPlan(item);
  } catch (err) {
    if (dialog.item !== item) return;
    $("#backlog-plan-status").textContent = "";
    $("#backlog-plan-retry").hidden = false;
    showRequestError($("#backlog-plan-error"), err);
  } finally {
    restore?.();
  }
}

function showBacklogPlan(item) {
  const edited = $("#backlog-plan").value !== item.shown;
  const plan = edited ? null : item.plan;
  const refused = plan && (!plan.text.trim() || plan.check.some((p) => p.error
    || ["unproven-claim", "unchecked-claim"].includes(p.code) || p.message.includes("will end unverified")));
  $("#backlog-plan-status").textContent = edited ? "Unsaved changes · Save to check this version."
    : !plan ? "No saved plan." : plan.approved ? "Approved." : refused ? "Cannot approve. Edit and save again."
      : "Saved and checked. Not yet approved.";
  $("#backlog-findings").replaceChildren(...(plan?.check ?? []).map((p) =>
    el("li", { text: `${p.error ? "Error" : p.info ? "Note" : "Warning"}: ${p.message}` })));
  $("#backlog-plan-save").hidden = Boolean(plan);
  $("#backlog-approve").hidden = !plan || refused || plan.approved;
}

async function saveBacklogPlan(item, approve) {
  const dialog = $("#backlog-item-dialog");
  const input = $("#backlog-plan");
  const button = approve ? $("#backlog-approve") : $("#backlog-plan-save");
  if (input.readOnly || button.hidden || buttonBusy(button)) return;
  if (approve && input.value !== item.shown) {
    showBacklogPlan(item);
    return;
  }
  const error = $("#backlog-plan-error");
  error.textContent = "";
  const text = approve ? item.plan.text : input.value;
  if (!text.trim()) {
    error.textContent = "Enter a plan to save.";
    input.focus();
    return;
  }
  input.readOnly = true;
  try {
    const path = backlogPath(item.repo, `/${item.number}/plan${approve ? "/approve" : ""}`);
    const saved = await busyButton(button, approve ? "Approving…" : "Checking…", () => api(path, {
      method: approve ? "POST" : "PUT", body: JSON.stringify({ text }),
    }));
    if (dialog.item !== item) return;
    item.changed = true;
    item.plan = saved.plan;
    item.shown = input.value;
    showBacklogPlan(item);
    if (document.activeElement === button || document.activeElement === document.body) input.focus();
  } catch (err) {
    if (dialog.item === item) showRequestError(error, err);
  } finally {
    if (dialog.item === item) input.readOnly = false;
  }
}
