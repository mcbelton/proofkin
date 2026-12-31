// ---------- schedules ----------
const relative = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
const andList = new Intl.ListFormat(undefined, { type: "conjunction" });
const DAY_KEYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/** How a schedule's run ended: its tag's class, its words and its icon. */
const LAST_STATUS = {
  running: ["running", "Running", "▸"],
  passed: ["done", "Passed", "✓"],
  // It ended with no claim proven: neither a pass nor a failure (#4569).
  unverified: ["unverified", "done · nothing proven", "○"],
  failed: ["failed", "Failed", "✕"],
  "not-run": ["cancelled", "Didn't start", "⊘"],
  missed: ["failed", "Missed", "✕"],
  cancelled: ["cancelled", "Cancelled", "⊘"],
};

/** The tag of a run that ended as `status`: its icon, which screen readers skip, and its words. */
function scheduleRunTag(status) {
  const [cls, label, glyph] = LAST_STATUS[status] ?? ["skipped", status];
  return el("span", { class: `tag ${cls}` },
    glyph ? el("span", { class: "status-icon", "data-glyph": glyph, "aria-hidden": "true" }) : null, label);
}

function scheduleOffset(seconds) {
  const minutes = Math.floor(Math.abs(seconds) / 60);
  const hh = String(Math.floor(minutes / 60)).padStart(2, "0");
  const mm = String(minutes % 60).padStart(2, "0");
  return `UTC${seconds < 0 ? "−" : "+"}${hh}:${mm}`;
}

function scheduleZoneLabel(zone) {
  if (!zone) return "agent time";
  const offset = scheduleOffset(zone.offset_seconds);
  return zone.name ? `${zone.name} (now ${offset})` : `agent time (now ${offset})`;
}

/// In the same zone, naming it once by the picker is enough.
function scheduleSuffix(zone, unix) {
  if (!zone) return "";
  const browser = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const offset = zone.offsets?.[unix] ?? zone.offset_seconds;
  const here = new Date(unix == null ? Date.now() : unix * 1000);
  if ((zone.name === browser || (zone.name === "Etc/UTC" && browser === "UTC"))
      && offset === -here.getTimezoneOffset() * 60) return "";
  if (!zone.name && unix == null) return ` ${scheduleZoneLabel(zone)}`;
  return ` ${zone.name || scheduleOffset(offset)}`;
}

/// Use the agent's wall clock and calendar day, but the reader's locale. The
/// offset at a run can differ from today's, even within a three-run preview.
function when(unix, zone = state.scheduleZone) {
  if (unix == null) return "";
  const offset = zone?.offsets?.[unix] ?? zone?.offset_seconds ?? 0;
  const d = new Date((unix + offset) * 1000);
  const now = new Date(Date.now() + (zone?.offset_seconds ?? 0) * 1000);
  const timeZone = zone ? "UTC" : undefined;
  const time = d.toLocaleTimeString([], { timeZone, hour: "numeric", minute: "2-digit" });
  const today = d.toLocaleDateString([], { timeZone }) === now.toLocaleDateString([], { timeZone });
  const day = today ? "today" : d.toLocaleDateString([], { timeZone, weekday: "short", month: "short", day: "numeric" });
  return `${day} ${time}${scheduleSuffix(zone, unix)}`;
}

/// A time relative to now: "in 3 hours", "5 minutes ago".
function fromNow(unix) {
  const secs = unix - Date.now() / 1000;
  const abs = Math.abs(secs);
  const [value, unit] = abs < 45 ? [secs, "second"] : abs < 2700 ? [secs / 60, "minute"]
    : abs < 64800 ? [secs / 3600, "hour"] : [secs / 86400, "day"];
  return relative.format(Math.round(value), unit);
}

function timeEl(unix, mode) {
  const title = when(unix);
  const absolute = mode === "next" || scheduleSuffix(state.scheduleZone, unix);
  const text = mode === "absolute" ? title : fromNow(unix) + (absolute ? ` · ${title}` : "");
  return el("time", { datetime: new Date(unix * 1000).toISOString(), title, text });
}

function dayName(key, style = "short") {
  // 1 January 2024 was a Monday.
  return new Date(2024, 0, 1 + DAY_KEYS.indexOf(key)).toLocaleDateString([], { weekday: style });
}

function timeText(hhmm) {
  const [h, m] = hhmm.split(":").map(Number);
  return new Date(Date.UTC(2024, 0, 1, h, m)).toLocaleTimeString([], { timeZone: "UTC", hour: "numeric", minute: "2-digit" });
}

/// When a schedule runs, in plain words: "Every 2 hours", "Weekdays at 08:30".
function describeWhen(parts, raw, zone = state.scheduleZone) {
  if (!parts) return raw + scheduleSuffix(zone);
  if (parts.every_minutes) {
    const m = parts.every_minutes;
    const [n, unit] = m % 1440 === 0 ? [m / 1440, "day"] : m % 60 === 0 ? [m / 60, "hour"] : [m, "minute"];
    return n === 1 ? `Every ${unit}` : `Every ${n} ${unit}s`;
  }
  const days = [...(parts.days ?? [])].sort((a, b) => DAY_KEYS.indexOf(a) - DAY_KEYS.indexOf(b));
  const at = timeText(parts.time) + scheduleSuffix(zone);
  const key = days.join(",");
  if (!days.length) return `Every day at ${at}`;
  if (key === "mon,tue,wed,thu,fri") return `Weekdays at ${at}`;
  if (key === "sat,sun") return `Weekends at ${at}`;
  return `${andList.format(days.map((d) => dayName(d, "long")))} at ${at}`;
}

function scheduleRefresh() {
  return scheduleRefresh.state ??= {
    pending: null, reads: null, deferred: null, changes: 0,
    again: false, skipped: false, reconcile: false,
    // The read left undrawn for its follow-up, { res, changed }, in case that fails.
    fallback: null,
    // For each request in flight and the fallback, oldest first: what changed on screen or an
    // action set since it started, "row name" for each schedule in the reply to a request
    // started after it, and "zone" once such a reply is drawn.
    waiting: new Set(),
  };
}

/** Says in the panel what the two plan settings are now. The page's own links stay, so a
 * focused one keeps the focus, and nothing is said of a setting that isn't known. */
function renderScheduleSettings() {
  const say = (selector, value, on, off) => {
    const node = $(selector);
    const text = value === undefined ? "not known yet" : value ? on : off;
    if (node && node.textContent !== text) node.textContent = text;
  };
  say("#schedule-resume-now", autoResumeEnabled, "on", "off");
  say("#schedule-signoffs-now", delegateSetting, "answered by the boss's model", "answered by you");
  const skips = $("#schedule-signoffs-skip");
  if (skips) skips.hidden = delegateSetting !== false;
}

/** The plan settings, read once the panel is first in view and followed from then on. */
function liveScheduleSettings() {
  return readShown("schedule-settings", $("#schedules-h")?.closest("section"), () => {
    const known = autoResumeEnabled !== undefined && delegateSetting !== undefined;
    settingWanted("plans", loadPlanSettings, known ? true : undefined);
  }, true);
}

/** Only share a pending read within the same load. loadChanged replaces its reads,
 * and a standalone refresh also needs a fresh list. */
async function loadSchedules() {
  const refresh = scheduleRefresh();
  if (refresh.pending && refresh.reads && refresh.reads === currentLoad()?.reads) return refresh.pending;
  return liveSchedules(false);
}

/** The fields of a schedule that change together. Pause, a save and a run change different parts. */
function scheduleParts() {
  return Object.entries({
    enabled: ["enabled"],
    when: ["when", "when_parts"],
    plan: ["plan", "steps", "source"],
    run: ["running", "live_plan_id", "last_run_unix", "last_result", "last_status", "last_run_id",
      "recent_runs", "last_skip", "retry_unix"],
    next: ["next_unix", "next_runs"],
  });
}

/** What drawing `list` in `zone` changes on screen: "part name" for each part of a schedule,
 * and "zone". */
function scheduleChanges(list, zone) {
  const shown = state.schedules ?? [];
  const differs = (a, b, fields) => fields.some((f) => JSON.stringify(a?.[f]) !== JSON.stringify(b?.[f]));
  const changes = differs(state.scheduleZone, zone, ["name", "offset_seconds"]) ? ["zone"] : [];
  for (const name of new Set([...shown, ...list].map((s) => s.name))) {
    const [was, is] = [shown, list].map((rows) => rows.find((s) => s.name === name));
    for (const [part, fields] of scheduleParts()) {
      if (!was || !is || differs(was, is, fields)) changes.push(`${part} ${name}`);
    }
  }
  return changes;
}

/** The reply's schedule, keeping the parts `changed` on screen since its request started. */
function mergeSchedule(shown, reply, changed) {
  const merged = { ...reply };
  for (const [part, fields] of scheduleParts()) {
    if (changed.has(`${part} ${shown.name}`)) for (const f of fields) merged[f] = shown[f];
  }
  if (!merged.enabled) return { ...merged, next_unix: null, next_runs: [], retry_unix: null };
  // The next runs follow from these. If neither list has this mix, leave them to the next read.
  const basis = (s) => JSON.stringify([s.enabled, s.when, s.last_run_unix, s.last_skip]);
  const known = [shown, reply].filter((s) => basis(s) === basis(merged));
  if (known.length < 2) {
    merged.next_unix = known[0]?.next_unix ?? null;
    merged.next_runs = known[0]?.next_runs ?? [];
  }
  return merged;
}

/** An out-of-order reply can be older or newer than the list on screen. Take only what that
 * list left unchanged since the request started: the reply can't undo a change there. Nor can it
 * remove a row a newer reply has, even an identical one: the next read confirms a deletion. */
function mergeSchedules(shown, reply, changed) {
  const row = (list, name) => list.find((s) => s.name === name);
  const touched = (name) => scheduleParts().some(([part]) => changed.has(`${part} ${name}`));
  return [
    ...shown.flatMap((s) => {
      const other = row(reply, s.name);
      if (other) return mergeSchedule(s, other, changed);
      return touched(s.name) || changed.has(`row ${s.name}`) ? s : [];
    }),
    ...reply.filter((s) => !row(shown, s.name) && !touched(s.name)),
  ];
}

/** The reply's zone, or the one on screen if that changed since the request started or a newer
 * reply was drawn, with the offsets of both lists' times. A time without its own entry is at its
 * list's current offset, which can differ between the two around a clock change. */
function mergeScheduleZones(shown, reply, changed) {
  const zone = state.scheduleZone;
  const current = changed.has("zone") ? zone : reply.time_zone ?? zone;
  if (!zone || !reply.time_zone || zone.name !== reply.time_zone.name) return current;
  const offsets = {};
  for (const [from, list] of [[reply.time_zone, reply.schedules], [zone, shown]]) {
    for (const s of list) {
      for (const unix of [s.next_unix, ...(s.next_runs ?? []), s.retry_unix, s.last_run_unix, s.last_skip?.due_unix,
        ...(s.recent_runs ?? []).map((run) => run.started_unix)]) {
        if (unix != null) offsets[unix] = from.offsets?.[unix] ?? from.offset_seconds;
      }
    }
  }
  return { ...current, offsets };
}

/** Draws a reply whole if nothing changed on screen since its request started, or no list has
 * shown yet, else merged. */
function drawSchedules(res, changed) {
  let { schedules, time_zone: zone = state.scheduleZone } = res;
  if (changed.size && state.schedules) {
    zone = mergeScheduleZones(state.schedules, res, changed);
    schedules = mergeSchedules(state.schedules, schedules, changed);
  }
  const changes = scheduleChanges(schedules, zone);
  const { waiting } = scheduleRefresh();
  for (const request of waiting) for (const change of changes) request.add(change);
  // Even an unchanged zone is newer than the replies to requests that started before this one.
  for (const request of waiting) {
    if (request === changed) break;
    request.add("zone");
  }
  renderSchedules(schedules, zone);
}

/** Tells the requests that started before this one which schedules its reply has. */
function noteScheduleRows(schedules, changed) {
  for (const request of scheduleRefresh().waiting) {
    if (request === changed) return;
    for (const s of schedules) request.add(`row ${s.name}`);
  }
}

/** Keeps the parts an action set from the other requests in flight and the fallback, even if its
 * reply changes nothing on screen. Not a part that changed since it started: the screen keeps that. */
function noteScheduleAction(path, init, changed) {
  if (!init?.body) return;
  const body = JSON.parse(init.body);
  const name = body.name ?? decodeURIComponent(path.split("/").pop());
  for (const [part] of scheduleParts()) {
    const set = `${part} ${name}`;
    if (!(part in body) || changed.has(set)) continue;
    for (const request of scheduleRefresh().waiting) if (request !== changed) request.add(set);
  }
}

/** Forgets the read left undrawn, and draws it first if its follow-up failed. */
function dropScheduleFallback(draw = false) {
  const refresh = scheduleRefresh();
  const { fallback } = refresh;
  if (!fallback) return;
  refresh.fallback = null;
  if (draw) drawSchedules(fallback.res, fallback.changed);
  refresh.waiting.delete(fallback.changed);
}

/** Reads and changes both return the whole list. Overlapping requests need a final read:
 * the agent can apply changes in either order. */
async function scheduleRequest(path, init) {
  const refresh = scheduleRefresh();
  const { fallback } = refresh;
  const changed = new Set();
  refresh.waiting.add(changed);
  if (refresh.changes || refresh.pending) refresh.reconcile = true;
  if (init) refresh.changes++;
  try {
    const res = await api(path, init);
    // A read with a follow-up due leaves the drawing to it, but never twice in a row:
    // steady events would otherwise keep the list from ever changing.
    const skip = !init && refresh.again && !refresh.skipped;
    if (!init) refresh.skipped = skip;
    if (!res.error) noteScheduleRows(res.schedules, changed);
    if (res.error) {
      if (!init) dropScheduleFallback(true);
    } else if (skip) {
      refresh.fallback = { res, changed };
    } else {
      noteScheduleAction(path, init, changed);
      drawSchedules(res, changed);
      // Only a request sent after the fallback arrived is sure to have newer data.
      if (fallback && fallback === refresh.fallback) dropScheduleFallback();
    }
    return res;
  } catch (err) {
    // loadRead also shares failures. Let the next refresh try this endpoint again.
    if (!init) {
      currentLoad()?.reads.delete(path);
      dropScheduleFallback(true);
    }
    throw err;
  } finally {
    if (refresh.fallback?.changed !== changed) refresh.waiting.delete(changed);
    if (init) refresh.changes--;
    else {
      refresh.pending = null;
      refresh.reads = null;
    }
    // Events needn't wait for a slow action reply. Reconcile once all changes settle.
    if (!refresh.pending && (refresh.again || (refresh.reconcile && !refresh.changes))) {
      refresh.again = false;
      refresh.reconcile = false;
      Promise.resolve(liveSchedules()).catch((err) => toast(err.message, "error"));
    }
  }
}

function showSchedulePlan(plan) {
  needsYouOpenCard("tasks");
  // Run now can answer before its first task arrives. Don't take focus back
  // if the owner has moved on, or follow a link that has since disappeared.
  const focus = document.activeElement;
  revealStartedPlan(plan, live().paused ? 0 : 40, (key) => {
    if (document.activeElement !== focus && document.activeElement !== document.body) return;
    if (!state.schedules.some((s) => s.live_plan_id === plan)) return;
    taskGroupsReveal(key, live().paused ? () => toast("Resume live updates to see this plan in Tasks.") : null);
  });
}

function scheduleHistory(s) {
  if (!s.recent_runs?.length) return null;
  // Don't show the current run as an earlier one while its retrospective is still running.
  const earlier = s.recent_runs.filter((run) => run.id !== s.last_run_id);
  return el("div", { class: "last-run" },
    earlier.length ? el("span", { class: "muted small", text: "Earlier runs, newest first" }) : null,
    ...earlier.map((run) => {
      const label = LAST_STATUS[run.status]?.[1] ?? run.status;
      const title = `${label} · ${when(run.started_unix)} · ${run.id}`;
      return el("button", {
        type: "button", class: "btn link small", title, "aria-label": `Open run: ${title}`,
        onclick: () => openRun(run.id, { title: s.name, verdict: label }),
      }, scheduleRunTag(run.status));
    }),
    el("button", {
      type: "button", class: "btn link small", onclick: () => showScheduleRuns(s.name),
    }, "All runs"));
}

// Remember the focused card in display order, before a reply replaces the list. Cards the
// pane's find hides can't take the focus, so they don't count.
function scheduleFocusTarget(list, focused) {
  const card = focused?.closest?.("[data-schedule]");
  if (!card || !list.contains(card)) return null;
  const found = () => [...list.querySelectorAll("[data-schedule]:not(.pane-find-miss)")];
  const index = Math.max(found().indexOf(card), 0);
  const selector = reconcileFocusSelector(focused, card);
  return () => {
    // The find sees the new cards only after this draw: find now, before choosing one.
    if (typeof paneFindRefresh === "function") paneFindRefresh();
    const cards = found();
    const same = cards.find((row) => row.dataset.schedule === card.dataset.schedule);
    return (selector && same?.querySelector(selector)) || same
      || cards[Math.min(index, cards.length - 1)] || $("#schedules-h");
  };
}

function renderSchedules(schedules, zone = state.scheduleZone) {
  // Get started's Set up more reads them.
  state.schedules = schedules;
  state.scheduleZone = zone;
  const list = $("#schedule-list");
  const refocus = scheduleFocusTarget(list, document.activeElement);
  $("#schedules-count").textContent = schedules.length;
  list.replaceChildren();
  if (!schedules.length) {
    list.append(el("li", { class: "empty" }, "None yet. Write or pick a plan in ", el("strong", { text: "Plan" }),
      " mode, then press ", el("strong", { text: "Schedule…" }), ` to run it on its own, e.g. every weekday at ${timeText("09:00")}${scheduleSuffix(zone)}.`));
  }
  // Its toolbar (ui/pane-sections.js) filters and sorts them.
  const shown = typeof paneSectionShow === "function"
    ? paneSectionShow("schedules", schedules, () => renderSchedules(state.schedules)) : schedules;
  if (schedules.length && !shown.length) list.append(paneSectionNone());
  const act = async (button, path, init, done) => {
    if (buttonBusy(button)) return;
    const restore = markBusy(button);
    try {
      await scheduleRequest(path, init);
      if (done) toast(done);
    } catch (err) {
      toast(err.message, "error");
    } finally {
      restore();
    }
  };
  for (const s of shown) {
    const status = s.running ? ["running", "Running"] : s.enabled ? ["done", "Active"] : ["skipped", "Paused"];
    const path = `/api/schedules/${encodeURIComponent(s.name)}`;
    const meta = [describeWhen(s.when_parts, s.when), `${s.steps} step${s.steps === 1 ? "" : "s"}`, s.source || null]
      .filter(Boolean).join(" · ");
    const next = s.enabled && s.next_unix && !s.running
      ? el("div", { class: "task-meta" }, "Next run ", timeEl(s.next_unix, "next"))
      : null;
    const skip = s.last_skip;
    const skipped = skip ? el("div", { class: "last-run" },
      el("span", { class: "muted small", text: "Last run" }),
      el("span", { class: "tag skipped", text: "Skipped" }),
      el("span", { class: "small" }, timeEl(skip.due_unix, "absolute"), `: ${skip.reason}`)) : null;
    let last = null;
    let why = null;
    if (s.running) {
      const started = s.last_run_unix != null
        ? el("span", { class: "muted small" }, "Started ", timeEl(s.last_run_unix, "absolute")) : null;
      const show = s.live_plan_id != null ? el("button", {
        type: "button", class: "btn link small",
        onclick: () => showSchedulePlan(s.live_plan_id),
      }, "Show in Tasks") : null;
      if (started || show) last = el("div", { class: "last-run" }, started, show);
    } else if (s.last_status && s.last_status !== "running") {
      const label = LAST_STATUS[s.last_status]?.[1] ?? s.last_status;
      last = el("div", { class: "last-run" },
        el("span", { class: "muted small", text: skip ? "Previous run" : "Last run" }),
        scheduleRunTag(s.last_status),
        s.last_run_unix ? el("span", { class: "muted small" }, timeEl(s.last_run_unix)) : null,
        s.last_run_id ? el("button", {
          type: "button", class: "btn link small", onclick: () => openRun(s.last_run_id, { title: s.name, verdict: label }),
        }, "Open run") : null);
      const detail = (s.last_result ?? "").replace(/^(not run yet \(trying again\)|missed|cancelled):\s*/, "");
      why = s.retry_unix
        ? el("div", { class: "task-meta warn-text" }, "Trying again ", timeEl(s.retry_unix), `: ${detail}`)
        : detail ? el("div", { class: "task-meta", text: detail }) : null;
    }
    const card = el("li", { class: "task schedule", "data-schedule": s.name, tabindex: "-1" },
      el("div", { class: "task-top" },
        el("span", { class: "task-title", text: s.name }),
        el("span", { class: `tag ${status[0]}`, text: status[1] })),
      el("div", { class: "task-meta", text: meta }),
      next, skipped, last, why, scheduleHistory(s),
      el("details", {}, el("summary", { text: "Plan" }), el("pre", { text: s.plan })),
      el("div", { class: "task-actions" },
        el("button", {
          type: "button", class: "btn small", disabled: s.running, title: "Run it now, once",
          onclick: (e) => act(e.currentTarget, `${path}/run`, { method: "POST" }, `Started '${s.name}'`),
        }, "Run now"),
        el("button", {
          type: "button", class: "btn small", "data-focus": "toggle",
          title: s.enabled ? "Stop running it until you resume it" : "Run it again; its time counts from now",
          onclick: (e) => act(e.currentTarget, path, { method: "PATCH", body: JSON.stringify({ enabled: !s.enabled }) },
            s.enabled ? `Paused '${s.name}'` : `Resumed '${s.name}'`),
        }, s.enabled ? "Pause" : "Resume"),
        el("button", { "data-icon": "edit", type: "button", class: "btn small", onclick: () => openScheduleDialog(s) }, "Edit"),
        el("button", {
          "data-icon": "trash", "data-focus": "delete",
          type: "button", class: "btn small danger",
          onclick: async (e) => {
            const button = e.currentTarget;
            const ok = await confirmDialog({
              title: `Delete schedule ${s.name}?`,
              body: "It stops running. Its past runs stay under Evidence runs.",
              confirm: "Delete schedule",
              danger: true,
              irreversible: true,
              focusFallback: scheduleFocusTarget(list, button),
            });
            if (ok) await act(button, path, { method: "DELETE" }, `Deleted '${s.name}'`);
          },
        }, "Delete")));
    // What the pane's find bar (ui/pane-find.js) reads of it.
    list.append(typeof paneFindTag === "function" ? paneFindTag(card, paneFindScheduleRecord(s)) : card);
  }
  if (refocus) refocus().focus();
}

let scheduleEditing = null;

function buildDayToggles() {
  const box = $("#when-days");
  if (box.childElementCount) return;
  box.append(...DAY_KEYS.map((d) => el("label", { class: "day", title: dayName(d, "long") },
    el("input", { type: "checkbox", value: d }), el("span", { text: dayName(d) }))));
}

function syncWhenPicker() {
  const repeat = $("#when-repeat").value;
  $("#when-time-field").hidden = repeat === "interval" || repeat === "custom";
  $("#when-interval-field").hidden = repeat !== "interval";
  $("#when-days").hidden = repeat !== "days";
  $("#when-custom-field").hidden = repeat !== "custom";
  previewWhen();
}

/// The schedule's `when` from the picker ("" while incomplete).
function whenFromPicker() {
  const repeat = $("#when-repeat").value;
  const time = $("#when-time").value;
  if (repeat === "interval") {
    const n = Number($("#when-every").value);
    return Number.isInteger(n) && n > 0 ? `every ${n}${$("#when-unit").value}` : "";
  }
  if (repeat === "custom") return $("#when-custom").value.trim();
  if (repeat === "days") {
    const days = [...$("#when-days").querySelectorAll("input:checked")].map((i) => i.value);
    return days.length && time ? `${days.join(",")} ${time}` : "";
  }
  return time ? `${repeat} ${time}` : "";
}

function scheduleWhenField() {
  switch ($("#when-repeat").value) {
    case "interval": return $("#when-every");
    case "custom": return $("#when-custom");
    case "days":
      if (!$("#when-days input:checked")) return $("#when-days input");
  }
  return $("#when-time");
}

// Keep the field's hints. A save error replaces a preview error on the same field.
function scheduleProblem(out, message = "", field = null) {
  const old = out.invalidField;
  if (old) {
    old.removeAttribute("aria-invalid");
    if (out.originalHints) old.setAttribute("aria-describedby", out.originalHints);
    else old.removeAttribute("aria-describedby");
  }
  out.textContent = message;
  out.invalidField = field;
  if (field) {
    const preview = $("#when-preview");
    if (out !== preview && preview.invalidField === field) scheduleProblem(preview);
    out.originalHints = field.getAttribute("aria-describedby");
    field.setAttribute("aria-invalid", "true");
    field.setAttribute("aria-describedby", [out.originalHints, out.id].filter(Boolean).join(" "));
    if (out !== preview) field.focus();
  }
}

function clearScheduleNameError() {
  const error = $("#schedule-error");
  if (error.invalidField === $("#schedule-name")) scheduleProblem(error);
}

/// Sets the picker from a schedule's `when` and its parts, as the agent read them.
function setWhenPicker(text, parts) {
  buildDayToggles();
  for (const box of $("#when-days").querySelectorAll("input")) box.checked = false;
  $("#when-custom").value = text ?? "";
  if (!parts) {
    $("#when-repeat").value = text ? "custom" : "daily";
  } else if (parts.every_minutes) {
    const m = parts.every_minutes;
    const [n, unit] = m % 1440 === 0 ? [m / 1440, "d"] : m % 60 === 0 ? [m / 60, "h"] : [m, "m"];
    $("#when-repeat").value = "interval";
    $("#when-every").value = String(n);
    $("#when-unit").value = unit;
  } else {
    const key = parts.days.join(",");
    $("#when-time").value = parts.time;
    $("#when-repeat").value = !parts.days.length ? "daily" : key === "mon,tue,wed,thu,fri" ? "weekdays"
      : key === "sat,sun" ? "weekends" : "days";
    for (const box of $("#when-days").querySelectorAll("input")) box.checked = parts.days.includes(box.value);
  }
  syncWhenPicker();
}

let whenTimer = null;
/// Shows, as the picker changes, what the schedule means and its next runs.
function previewWhen() {
  clearTimeout(whenTimer);
  whenTimer = null;
  const out = $("#when-preview");
  scheduleProblem(out);
  const error = $("#schedule-error");
  if (error.invalidField && error.invalidField !== $("#schedule-name")) scheduleProblem(error);
  const text = whenFromPicker();
  if (!text) {
    out.dataset.state = "bad";
    const field = scheduleWhenField();
    if (field.closest("#when-days")) scheduleProblem(out, "Pick at least one day.", field);
    return;
  }
  const timer = setTimeout(async () => {
    try {
      const res = await api("/api/schedule-preview", {
        method: "POST", body: JSON.stringify({ when: text, editing: scheduleEditing?.name }),
      });
      if (whenTimer !== timer || whenFromPicker() !== text) return;
      const zone = res.time_zone ?? state.scheduleZone;
      $("#when-zone").textContent = scheduleZoneLabel(zone);
      out.dataset.state = res.ok ? "ok" : "bad";
      if (res.ok) {
        out.textContent = `${describeWhen(res.parts, text, zone)}. Next runs: ${res.next.map((t) => when(t, zone)).join(" · ")}`;
      } else if (error.invalidField !== scheduleWhenField()) {
        scheduleProblem(out, res.error, scheduleWhenField());
      }
    } catch (err) {
      if (whenTimer !== timer || whenFromPicker() !== text) return;
      out.dataset.state = "bad";
      out.textContent = err.message;
    }
  }, 250);
  whenTimer = timer;
}

/// Whether the dialog saves the plan in the composer, not the one its schedule has.
function scheduleFromEditor() {
  return !scheduleEditing || $("#schedule-replan").checked;
}

/// The plan the dialog's schedule would run.
function schedulePlanText() {
  return scheduleFromEditor() ? $("#composer-input").value : scheduleEditing.plan;
}

/// Shows why a save of `plan` was held: its `waits`, steps that wait for a person in every run,
/// each with its warning, and Schedule anyway, which saves that plan only. The `delegated`
/// sign-offs beside them wait for nobody. Without `waits`, there is nothing to confirm.
function showScheduleWaits({ waits, delegated } = {}, plan = null) {
  const held = Boolean(waits?.length);
  if (!held && document.activeElement === $("#schedule-anyway")) $("#schedule-submit").focus();
  $("#schedule-anyway-field").hidden = !held;
  $("#schedule-dialog").waitsPlan = held ? plan : null;
  const list = (items) => el("ul", {}, ...items.map(({ warning }) => el("li", { text: warning })));
  $("#schedule-waits").replaceChildren(...(held ? [
    el("p", { text: `${scheduleEditing ? "Your changes aren't saved" : "This plan isn't scheduled"} yet: its runs would wait for a person.` }),
    list(waits),
    ...(delegated?.length ? [
      el("p", { class: "muted", text: "For your information, these don't wait for a person:" }), list(delegated),
    ] : []),
  ] : []));
}

/// Schedule anyway: sends the form again, confirming the waits it shows. It goes through the
/// form's submit, so the dialog knows what was typed was sent (guardDialog).
function confirmScheduleWaits() {
  const form = $("#schedule-form");
  form.confirming = true;
  try {
    form.requestSubmit();
  } finally {
    form.confirming = false;
  }
}

/// Draft a plan for this schedule…: opens the plan editor on Describe, whose drafts are then for
/// a schedule. The name and the time picked stay for when Schedule… opens again.
function draftForSchedule() {
  $("#schedule-dialog").close();
  openPlanDraft($("#schedule-open"), { forSchedule: true });
}

/// The preview is advisory. Saving checks again, and its answer takes precedence.
async function checkSchedulePlan() {
  const dialog = $("#schedule-dialog");
  const fromEditor = scheduleFromEditor();
  const text = schedulePlanText();
  const check = {};
  dialog.planCheck = check;
  showScheduleWaits();
  scheduleProblem($("#schedule-error"));
  $("#schedule-warning").textContent = "";
  try {
    const res = await api("/api/schedule-check", {
      method: "POST", body: JSON.stringify({ text, shown_names: fromEditor }),
    });
    if (dialog.planCheck !== check) return;
    $("#schedule-error").textContent = res.error ?? "";
    $("#schedule-warning").textContent = (res.warnings ?? []).join("\n");
  } catch (err) {
    if (dialog.planCheck === check) $("#schedule-error").textContent = err.message;
  }
}

/// Checks the plan "Also replace its plan" picks. A save under way, or done with warnings to
/// acknowledge, keeps the dialog: its own check covers the plan it sent.
function scheduleReplanChanged() {
  if ($("#schedule-dialog").planCheck?.saving || $("#schedule-form").dataset.saved) return;
  return checkSchedulePlan();
}

/// Schedules the plan in the composer, or (`edit`) changes an existing schedule.
function openScheduleDialog(edit = null) {
  const text = $("#composer-input").value.trim();
  if (!edit && !text) {
    toast("Write or pick a plan first, then schedule it", "error");
    $("#composer-input").focus();
    return;
  }
  prepareDialog("#schedule-dialog");
  scheduleEditing = edit;
  $("#schedule-form").removeAttribute("data-saved");
  $("#schedule-cancel").textContent = "Cancel";
  $("#when-zone").textContent = scheduleZoneLabel(state.scheduleZone);
  $("#schedule-h").textContent = edit ? `Edit schedule ${edit.name}` : "Schedule this plan";
  $("#schedule-submit").textContent = edit ? "Save changes" : "Schedule";
  $("#schedule-anyway").textContent = edit ? "Save anyway" : "Schedule anyway";
  $("#schedule-draft-field").hidden = Boolean(edit);
  const name = $("#schedule-name");
  name.addEventListener("input", clearScheduleNameError);
  if (edit) {
    name.value = edit.name;
    name.dataset.edit = "1";
  } else if (name.dataset.edit) {
    name.value = "";
    delete name.dataset.edit;
  }
  name.disabled = Boolean(edit);
  if (!edit && !name.value && state.playbook) name.value = state.playbook;
  $("#schedule-replan-field").hidden = !(edit && text && text !== edit.plan.trim());
  $("#schedule-replan").checked = false;
  if (edit) setWhenPicker(edit.when, edit.when_parts);
  else {
    buildDayToggles();
    syncWhenPicker();
  }
  $("#schedule-dialog").showModal();
  (edit || name.value ? $("#when-repeat") : name).focus();
  checkSchedulePlan();
}

/// Saves the dialog's schedule. A plan that waits for a person is held until Schedule anyway
/// confirms it (confirmScheduleWaits).
async function submitSchedule(e) {
  e.preventDefault();
  const dialog = $("#schedule-dialog");
  const form = $("#schedule-form");
  const submit = $("#schedule-submit");
  const anyway = $("#schedule-anyway");
  if (form.dataset.saved || buttonBusy(submit) || buttonBusy(anyway)) return;
  const button = form.confirming ? anyway : submit;
  const planned = schedulePlanText();
  // The confirmation is for the plan its warnings are about: a changed one is asked about again.
  const confirmed = Boolean(form.confirming) && dialog.waitsPlan === planned;
  dialog.planCheck = null;
  const error = $("#schedule-error");
  const name = $("#schedule-name").value.trim();
  const at = whenFromPicker();
  if (!scheduleEditing && !name) {
    scheduleProblem(error, "Give the schedule a name.", $("#schedule-name"));
    return;
  }
  if (!at) {
    const field = scheduleWhenField();
    scheduleProblem(error, field.closest("#when-days") ? "Pick at least one day." : "Say when it runs.", field);
    return;
  }
  scheduleProblem(error);
  const warning = $("#schedule-warning");
  warning.textContent = "";
  if (!form.confirming) showScheduleWaits();
  const plan = $("#composer-input").value;
  const restore = markBusy(button, "Saving…");
  const release = holdButtons([button === submit ? anyway : submit, $("#schedule-draft")]);
  const saving = { saving: true };
  dialog.planCheck = saving;
  const current = () => dialog.planCheck === saving && dialog.open;
  const refused = (message, field) => {
    if (field === "name" && !scheduleEditing && $("#schedule-name").value.trim() === name) {
      scheduleProblem(error, message, $("#schedule-name"));
    } else if (field === "when" && whenFromPicker() === at) {
      scheduleProblem(error, message, scheduleWhenField());
    } else scheduleProblem(error, message);
  };
  try {
    const editing = scheduleEditing;
    let res;
    if (editing) {
      const body = { when: at };
      if ($("#schedule-replan").checked) body.plan = plan;
      if (confirmed) body.confirm_waits = true;
      res = await scheduleRequest(`/api/schedules/${encodeURIComponent(editing.name)}`, { method: "PUT", body: JSON.stringify(body) });
    } else {
      const book = state.playbook;
      res = await scheduleRequest("/api/schedules", {
        method: "POST",
        body: JSON.stringify({
          name, when: at, plan, source: book ? `playbook ${book}` : "", ...(confirmed ? { confirm_waits: true } : {}),
        }),
      });
    }
    const delegated = (res.delegated ?? []).map((d) => d.warning);
    const warnings = [...new Set([...(res.warnings ?? []), ...delegated])].join("\n");
    if (res.error) {
      if (!current()) {
        toast(res.error, "error");
        return;
      }
      warning.textContent = warnings;
      refused(res.error, res.field);
      return;
    }
    // Scheduled, the plan editor no longer keeps the plan as unsaved.
    if (!editing) planDraftDone(plan);
    const saved = res.schedules.find((s) => s.name === (editing?.name ?? name));
    const next = saved?.next_unix ? `; next run ${when(saved.next_unix, res.time_zone)}` : "";
    const message = `${editing ? "Saved" : "Scheduled"} '${saved?.name ?? name}'${next}`;
    // A late answer must not close a newly opened dialog or replace its check.
    if (!current()) {
      toast([message, warnings].filter(Boolean).join("\n"));
    } else if (warnings) {
      showScheduleWaits();
      warning.textContent = warnings;
      form.dataset.saved = "1";
      $("#schedule-h").textContent = message;
      $("#schedule-cancel").textContent = "Done";
      $("#schedule-cancel").focus();
    } else {
      dialog.close();
      toast(message);
    }
  } catch (err) {
    if (!current()) {
      toast(err.message, "error");
      return;
    }
    const { waits, delegated, warnings = [], field } = err.body ?? {};
    if (waits?.length) {
      showScheduleWaits({ waits, delegated }, planned);
      const told = [...waits, ...(delegated ?? [])].map((w) => w.warning);
      warning.textContent = warnings.filter((w) => !told.includes(w)).join("\n");
    } else {
      // Another refusal leaves the warnings about this same plan, and Schedule anyway, standing.
      if (dialog.waitsPlan !== planned) showScheduleWaits();
      refused(err.message, field);
      warning.textContent = warnings.join("\n");
    }
  } finally {
    saving.saving = false;
    release();
    restore();
  }
}

/** A second opener, even after Close or a visit to another run, shares the pending read. */
function openRun(id, summary = {}) {
  const dialog = $("#run-dialog");
  const pending = dialog.pendingRuns ??= new Map();
  let load = pending.get(id);
  if (!load) {
    load = { id };
    pending.set(id, load);
  }
  if (!dialog.open || dialog.runLoad !== load) {
    runDialogFor(`Evidence run ${id}`);
    dialog.runLoad = load;
    // A card may know more than the link that first started this read.
    const row = state.runs?.find((r) => r.id === id && r.steps_done != null);
    load.summary = { ...load.summary, ...summary };
    if (row) load.summary = { ...runCardSummary(row), title: row.title || load.summary.title };
    const { title, verdict, counts } = load.summary;
    const known = [title, verdict, counts].filter(Boolean).join(" · ");
    // Keep the live status outside the busy report so it can be announced immediately.
    $("#run-verdict").replaceChildren(known ? `${known} · ` : "",
      el("span", { id: "run-loading", role: "status", text: "Loading the run…" }));
    $("#run-report").setAttribute("aria-busy", "true");
    dialog.setAttribute("aria-describedby", "run-loading");
  }
  if (!dialog.open) dialog.showModal();
  $("#run-close").focus();
  load.promise ??= fillRunDialog(dialog, load);
  return load.promise;
}

async function fillRunDialog(dialog, load) {
  const { id } = load;
  const current = () => dialog.open && dialog.runLoad === load;
  const report = $("#run-report");
  let run;
  try {
    // Share only the pending read in openRun, never a completed one from a page refresh.
    run = await api(`/api/runs/${encodeURIComponent(id)}`, { cache: "no-store", answered: {} });
    if (!current()) return;
    $("#run-download").hidden = false;
    $("#run-download").onclick = (e) => downloadRun(id, e.currentTarget);
    $("#run-verdict").textContent = run.verdict;
    $("#run-verdict").dataset.pass = String(Boolean(run.summary.passed || run.summary.pull_request_checks_passed));
    $("#run-released-waits").replaceChildren(...(run.released_waits ?? []).map(runReleasedWait));
    const tracked = run.tracked;
    $("#run-tracked").hidden = !tracked?.issue;
    $("#run-tracked").replaceChildren(...(tracked?.issue ? trackedRunParts(tracked) : []));
    $("#run-signatures").replaceChildren(...run.signatures.map((s) => el("li", { class: s.ok ? "ok" : "bad" },
      el("strong", { text: `${s.ok ? "✓" : "✗"} ${s.step}: ` }), s.text)));
    renderRunResume(id, run);
    $("#run-prototypes").replaceChildren(...(run.previews ?? []).map((p) =>
      el("button", { type: "button", class: "btn small", onclick: (e) => openPreview({ run: id, step: p.step }, e.currentTarget) },
        `${previewText(p.label)} of step ${p.step}`)),
      run.documents ? el("button", {
        type: "button", class: "btn small",
        title: "Read the Markdown documents this run's steps wrote, with their diagrams, drawn in a sandbox",
        onclick: (e) => docsView.open({ run: id }, e.currentTarget),
      }, `Documents (${run.documents})`) : "");
    renderRunPulls(id, run.pull_requests ?? []);
    renderRunWorkiq(run.workiq ?? []);
    renderRunGraph(id, run.graph ?? []);
    // The report holds the steps' results, which peers wrote: text from outside (#2624).
    report.replaceChildren(renderMarkdown(run.report, { untrusted: true }));
  } catch (err) {
    if (!current()) return;
    report.replaceChildren(
      el("p", { class: "form-error", role: "alert", text: `Could not load the run: ${err.message}` }),
      el("button", {
        type: "button", class: "btn small", "data-icon": "refresh", onclick: () => openRun(id, load.summary),
      }, "Try again"));
    return;
  } finally {
    dialog.pendingRuns.delete(id);
    if (dialog.runLoad === load) {
      if ($("#run-loading")) $("#run-verdict").textContent = "";
      report.removeAttribute("aria-busy");
      dialog.removeAttribute("aria-describedby");
    }
  }
  // These separate reads must not hold up the report or write into a later view.
  await Promise.all([renderRunE2e(id, run.e2e ?? 0, current), renderRunPerf(id, run.perf ?? 0, current)]);
}

function runReleasedWait({ wait, action, by, from, ts_ms }) {
  const source = { web_ui: "web UI", command_line: "CLI", api: "API", lead: "lead" }[from] ?? from;
  const what = {
    start_without_waiting: `Started without waiting for ${wait}`,
    start_now: `Start now: skipped the wait for ${wait}`,
    not_overlap: `Not a real overlap: stopped waiting for ${wait}`,
  }[action] ?? `${action}: ${wait}`;
  return el("li", { text: `${what} (by ${by}, ${source}, ${stamp(ts_ms)})` });
}

/// Where an evidence run was tracked (`tracked`, its issues as the agent kept them), for its
/// dialog: its issue on GitHub and its steps' sub-issues, or, for a run tracked in Azure Boards
/// (#1891), its work item and its steps' Tasks there, each a link; then its tracking problems.
function trackedRunParts(tracked) {
  const boards = planText.namesBoards(tracked.repo) || planText.isWorkItem(tracked.issue);
  const { number, url } = tracked.issue;
  return [
    boards ? "Tracked in Azure Boards as " : "Tracked on GitHub as ",
    externalLink(url, boards ? `work item ${number}` : `issue #${number}`),
    ...Object.entries(tracked.steps).flatMap(([step, issue], i) => [i ? ", " : ", its steps as ",
      boards
        ? externalLink(issue.url, `Task ${issue.number}`, `Task ${issue.number}: step ${step}'s Task, in Azure Boards`)
        : externalLink(issue.url, `#${issue.number}`, `Step ${step}'s issue, #${issue.number}`),
      ` (${step})`]),
    tracked.problems?.length ? ` · ${nOf(tracked.problems.length, "tracking problem")}: ${tracked.problems.join("; ")}` : "",
  ];
}

/// Run `id`'s steps as a graph, over its report: each with how it ended, and its issue. Named by
/// its run, so another run's starts with its parts as the layout opens them.
function renderRunGraph(id, steps) {
  $("#run-graph").hidden = !steps.length;
  if (steps.length) planGraph.show($("#run-graph-view"), planGraph.fromSteps(steps), { label: `Evidence run ${id}'s steps` });
}

/** A file's size, rounded: "820 KiB", "3.4 MiB". */
function bytesText(bytes) {
  if (bytes >= 2 ** 20) return `${(bytes / 2 ** 20).toFixed(1)} MiB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KiB`;
}

const E2E_STATUS = { failed: "✗ Failed", flaky: "! Flaky", passed: "✓ Passed", skipped: "– Skipped" };

/** The end-to-end tests run `id`'s e2e checks kept (`count` reports): each check's tally, then
 * its tests, failures first, with their error, screenshots inline and a failure's trace and
 * video to download, then the accessibility violations axe found. */
async function renderRunE2e(id, count, current) {
  const section = $("#run-e2e");
  const view = $("#run-e2e-view");
  section.hidden = !count;
  view.replaceChildren();
  if (!count) return;
  let reports;
  try {
    reports = (await api(`/api/runs/${encodeURIComponent(id)}/e2e`)).reports ?? [];
  } catch (err) {
    if (!current()) return;
    view.append(el("p", { class: "form-error", role: "alert", text: `Could not load the end-to-end tests: ${err.message}` }));
    return;
  }
  if (!current()) return;
  for (const report of reports) {
    const failing = report.tests.filter((t) => t.status === "failed" || t.status === "flaky").length;
    view.append(el("p", { class: `e2e-tally${failing ? " bad" : ""}` },
      el("strong", { class: "mono", text: report.check }), `: ${report.tally}`));
    for (const error of report.errors ?? []) view.append(el("pre", { class: "e2e-error", tabindex: "0", text: error }));
    if (report.truncated || report.omitted) {
      view.append(el("p", { class: "muted small", text: [
        report.truncated ? "More tests or violations than a run keeps: the rest are left out." : "",
        report.omitted ? `${nOf(report.omitted, "large file")} left out (screenshots or recordings).` : "",
      ].filter(Boolean).join(" ") }));
    }
    view.append(el("ul", { class: "e2e-tests", "aria-label": `Tests of ${report.check}, failures first` },
      ...report.tests.map((t) => e2eTestNode(id, t))));
    if (report.violations?.length) {
      view.append(el("h4", { text: "Accessibility violations" }),
        el("ul", { class: "e2e-violations" }, ...report.violations.map((v) => el("li", {},
          el("strong", { class: "mono", text: v.id }),
          v.impact ? ` (${v.impact})` : "",
          `: ${v.help} · ${nOf(v.nodes, "element")} · in ${v.test}`))));
    }
  }
}

/** One end-to-end test: how it ended, its title and theme or browser, its error, its
 * screenshots and, for a failure, its trace and video to download. */
function e2eTestNode(runId, t) {
  const files = [t.trace && ["Trace", t.trace], t.video && ["Video", t.video]].filter(Boolean);
  return el("li", { class: `e2e-test ${t.status}` },
    el("p", { class: "e2e-head" },
      el("span", { class: `e2e-status ${t.status}`, text: E2E_STATUS[t.status] ?? t.status }),
      el("span", { class: "e2e-title", text: t.title }),
      t.project ? el("span", { class: "badge neutral", text: t.project }) : null,
      el("span", { class: "muted small", text: `${t.file} · ${duration(t.millis)}` })),
    t.error ? el("pre", { class: "e2e-error", tabindex: "0", "aria-label": `Error of ${t.title}`, text: t.error }) : null,
    t.screenshots?.length ? el("div", { class: "e2e-shots" }, ...t.screenshots.map((s) => s.src
      ? el("figure", {},
        el("img", { src: s.src, alt: `Screenshot ${s.name} of ${t.title}${t.project ? ` (${t.project})` : ""}`, loading: "lazy" }),
        el("figcaption", { class: "muted small", text: s.name }))
      : el("button", { type: "button", class: "btn small", onclick: (e) => downloadE2eFile(runId, s, e.currentTarget) },
        `Download screenshot ${s.name}`))) : null,
    files.length ? el("div", { class: "task-actions" }, ...files.map(([what, f]) => el("button", {
      type: "button", class: "btn small", "aria-label": `Download the ${what.toLowerCase()} of ${t.title}`,
      onclick: (e) => downloadE2eFile(runId, f, e.currentTarget),
    }, `${what} (${bytesText(f.bytes)})`))) : null);
}

/** A latency in milliseconds, in the unit that reads best ("420.5 ms", "105 ns"). */
function perfMs(ms) {
  if (ms === null || ms === undefined) return "–";
  if (ms < 0.001) return `${Math.round(ms * 1e6)} ns`;
  if (ms < 1) return `${(ms * 1000).toFixed(1)} µs`;
  if (ms < 10_000) return `${ms.toFixed(1)} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}
function perfRate(rate) {
  return rate === null || rate === undefined ? "–" : `${rate.toFixed(1)}/s`;
}
function perfErrors(rate) {
  return rate === null || rate === undefined ? "–" : `${(rate * 100).toFixed(2)}%`;
}
function perfBytes(bytes) {
  return `${(bytes / 1e6).toFixed(1)} MB`;
}

/** The rows a perf report's charts and table show: each endpoint, or the whole run if the
 * tool measured no endpoints. */
function perfRows(report) {
  if (report.endpoints?.length) return report.endpoints;
  if (!report.total) return [];
  return [{ ...report.total, name: "Whole run", baseline: report.baseline?.total ?? null, slo: report.total_slo }];
}

/** A bar chart (SVG) of `rows`: a bar for each of `bars` ({key, cls, label}) per row, with
 * the baseline's value of `mark` as a solid line and its SLO as a dashed one. Its text is set
 * with textContent; the table beside it has the same numbers. */
function perfChart({ title, rows, bars, mark, format }) {
  const width = 640;
  const left = 190;
  const barH = 9;
  const rowH = bars.length * (barH + 3) + 14;
  const top = 6;
  const height = top + rows.length * rowH + 24;
  const values = rows.flatMap((r) => [...bars.map((b) => r[b.key]), r.baseline?.[mark], r.slo?.[mark]])
    .filter((v) => typeof v === "number" && v > 0);
  const scale = values.length ? Math.max(...values) : 1;
  const x = (v) => left + (width - left - 16) * (Math.max(0, v ?? 0) / scale);
  const svg = svgNode("svg", {
    viewBox: `0 0 ${width} ${height}`, class: "perf-chart", role: "img", focusable: "false",
    "aria-label": `${title}, by endpoint: bars for ${bars.map((b) => b.label).join(", ")}; a solid line marks the baseline, a dashed line the SLO. The table below has the numbers.`,
  });
  rows.forEach((r, i) => {
    const y = top + i * rowH;
    const name = svgNode("text", { x: String(left - 8), y: String(y + rowH / 2), "text-anchor": "end", "dominant-baseline": "middle", class: "perf-label" });
    name.textContent = r.name.length > 28 ? `${r.name.slice(0, 27)}…` : r.name;
    const row = svgNode("g", {}, name);
    const tip = svgNode("title", {});
    tip.textContent = `${r.name}: ${bars.map((b) => `${b.label} ${format(r[b.key])}`).join(", ")}`
      + (typeof r.baseline?.[mark] === "number" ? `; baseline ${format(r.baseline[mark])}` : "")
      + (typeof r.slo?.[mark] === "number" ? `; SLO ${format(r.slo[mark])}` : "");
    row.append(tip);
    bars.forEach((b, j) => row.append(svgNode("rect", {
      x: String(left), y: String(y + 4 + j * (barH + 3)), height: String(barH),
      width: String(Math.max(1, x(r[b.key]) - left)), class: `perf-bar ${b.cls}`,
    })));
    const line = (value, cls) => row.append(svgNode("line", {
      x1: String(x(value)), x2: String(x(value)), y1: String(y + 1), y2: String(y + rowH - 9), class: `perf-mark ${cls}`,
    }));
    if (typeof r.baseline?.[mark] === "number") line(r.baseline[mark], "baseline");
    if (typeof r.slo?.[mark] === "number") line(r.slo[mark], "slo");
    svg.append(row);
  });
  const axisY = top + rows.length * rowH + 4;
  svg.append(svgNode("line", { x1: String(left), x2: String(width - 16), y1: String(axisY), y2: String(axisY), class: "perf-axis" }));
  for (const at of [0, 0.5, 1]) {
    const tick = svgNode("text", { x: String(x(scale * at)), y: String(axisY + 14), "text-anchor": at === 0 ? "start" : at === 1 ? "end" : "middle", class: "perf-tick" });
    tick.textContent = format(scale * at);
    svg.append(tick);
  }
  return el("figure", { class: "perf-figure" }, svg,
    el("figcaption", { class: "perf-legend muted small" },
      ...bars.map((b) => el("span", {}, el("span", { class: `perf-swatch ${b.cls}`, "aria-hidden": "true" }), b.label)),
      el("span", {}, el("span", { class: "perf-swatch baseline", "aria-hidden": "true" }), "Baseline"),
      el("span", {}, el("span", { class: "perf-swatch slo", "aria-hidden": "true" }), "SLO")));
}

/** Every number of a perf report, beside its baseline and SLO, as a table. */
function perfTable(report) {
  const rows = report.endpoints?.length && report.total
    ? [{ ...report.total, name: "Whole run", baseline: report.baseline?.total ?? null, slo: report.total_slo }, ...report.endpoints]
    : perfRows(report);
  const vs = (value, base, format) => (base ? `${format(value)} (was ${format(base)})` : format(value));
  return el("div", { class: "table-wrap", tabindex: "0", role: "region", "aria-label": `Metrics of ${report.check}` },
    el("table", { class: "perf-table" },
      el("caption", { class: "muted small", text: report.baseline ? "Each value with its baseline's in brackets." : "No baseline yet." }),
      el("thead", {}, el("tr", {}, ...["Endpoint", "p50", "p95", "p99", "Max", "Throughput", "Errors", "Requests", "SLO"]
        .map((h) => el("th", { scope: "col", text: h })))),
      el("tbody", {}, ...rows.map((r) => el("tr", { class: r.name === report.slowest ? "slowest" : null },
        el("th", { scope: "row", class: "mono", text: r.name === report.slowest ? `${r.name} (slowest)` : r.name }),
        el("td", { text: vs(r.p50_ms, r.baseline?.p50_ms, perfMs) }),
        el("td", { text: vs(r.p95_ms, r.baseline?.p95_ms, perfMs) }),
        el("td", { text: vs(r.p99_ms, r.baseline?.p99_ms, perfMs) }),
        el("td", { text: perfMs(r.max_ms) }),
        el("td", { text: vs(r.throughput, r.baseline?.throughput, perfRate) }),
        el("td", { text: vs(r.error_rate, r.baseline?.error_rate, perfErrors) }),
        el("td", { text: String(r.requests) }),
        el("td", { text: perfSloText(r.slo) }))))));
}

function perfSloText(slo) {
  if (!slo) return "–";
  const parts = [["p50", slo.p50_ms, perfMs], ["p95", slo.p95_ms, perfMs], ["p99", slo.p99_ms, perfMs],
    ["max", slo.max_ms, perfMs], ["errors", slo.error_rate, perfErrors]]
    .filter(([, v]) => v !== null && v !== undefined)
    .map(([k, v, f]) => `${k} ≤ ${f(v)}`);
  if (slo.throughput !== null && slo.throughput !== undefined) parts.push(`throughput ≥ ${perfRate(slo.throughput)}`);
  return `${parts.join(", ")}${slo.source ? ` (${slo.source})` : ""}`;
}

/** A link to issue `issue` ({repo, number, url, title}) on GitHub, in a new tab. */
function perfIssueLink(issue) {
  const href = webAddressOf(issue.url);
  const text = `Filed as #${issue.number}`;
  return href
    ? el("a", { href, target: "_blank", rel: "noopener", class: "small", "aria-label": `${text} in ${issue.repo} on GitHub (opens in a new tab)` }, text)
    : el("span", { class: "small", text });
}

/** The model's analysis of a perf report: what is slow, then its fixes, each with a box to
 * file it as an issue in the tracker the run is tracked in (once). */
function perfAnalysisNode(runId, report) {
  const a = report.analysis;
  const issues = report.issues ?? {};
  const boxes = [];
  const items = new Map();
  const list = el("ul", { class: "perf-fixes", "aria-label": "Suggested fixes" }, ...a.fixes.map((f) => {
    const filed = issues[f.id];
    const box = el("input", { type: "checkbox", id: `perf-fix-${report.index}-${f.id}`, value: f.id, disabled: Boolean(filed) });
    if (!filed) boxes.push(box);
    const item = el("li", { class: "perf-fix" },
      el("p", { class: "perf-fix-head" },
        el("label", { for: box.id }, box, el("strong", { text: `${f.id}: ${f.title}` })),
        filed ? perfIssueLink(filed) : null),
      el("dl", {},
        el("dt", { text: "Cause" }), el("dd", { text: f.cause }),
        f.place ? [el("dt", { text: "Where" }), el("dd", { class: "mono", text: f.place })] : null,
        el("dt", { text: "Fix" }), el("dd", { text: f.fix })));
    items.set(f.id, item);
    return item;
  }));
  const error = el("p", { class: "form-error", role: "alert" });
  const button = el("button", { "data-icon": "issue", type: "submit", class: "btn primary", disabled: !boxes.length }, "File issues");
  const form = el("form", {
    class: "perf-analysis-form",
    "aria-label": `File fixes of ${report.check} as issues`,
    onsubmit: async (e) => {
      e.preventDefault();
      error.textContent = "";
      const fixes = boxes.filter((b) => b.checked && !b.disabled).map((b) => b.value);
      if (!fixes.length) {
        error.textContent = "Choose the fixes to file.";
        return;
      }
      if (buttonBusy(button)) return;
      const restore = markBusy(button, "Filing…");
      try {
        const res = await api(`/api/runs/${encodeURIComponent(runId)}/perf/issues`, {
          method: "POST", body: JSON.stringify({ report: report.index, fixes }),
        });
        for (const issue of res.issues ?? []) {
          const box = boxes.find((b) => b.value === issue.fix);
          if (box) { box.checked = false; box.disabled = true; }
          items.get(issue.fix)?.querySelector(".perf-fix-head")?.append(perfIssueLink(issue));
        }
        if (res.errors?.length) error.textContent = res.errors.join(" ");
        const made = (res.issues ?? []).filter((i) => !i.already).length;
        if (made) toast(`Filed ${nOf(made, "issue")}`);
      } catch (err) {
        error.textContent = err.message;
      } finally {
        restore();
        button.disabled = !boxes.some((b) => !b.disabled);
      }
    },
  },
  list,
  el("p", { class: "muted small", text: "Each fix you choose becomes an enhancement issue, labeled performance, in the tracker this run is tracked in, if the privacy guard allows it. A fix is filed once." }),
  error,
  el("div", { class: "form-actions" }, button));
  return el("div", { class: "perf-analysis" },
    el("h4", { text: "Analysis" }),
    el("p", {}, el("strong", { text: "Slowest: " }), a.slowest),
    a.summary ? el("p", { text: a.summary }) : null,
    form);
}

/** What run `id`'s perf checks measured (`count` reports): each check's result, charts of
 * its latency, throughput and error rate against the baseline and the SLOs, the table of
 * them, what missed, and the model's analysis with fixes to file as issues. */
async function renderRunPerf(id, count, current) {
  const section = $("#run-perf");
  const view = $("#run-perf-view");
  section.hidden = !count;
  view.replaceChildren();
  if (!count) return;
  let reports;
  try {
    reports = (await api(`/api/runs/${encodeURIComponent(id)}/perf`)).reports ?? [];
  } catch (err) {
    if (!current()) return;
    view.append(el("p", { class: "form-error", role: "alert", text: `Could not load the performance tests: ${err.message}` }));
    return;
  }
  if (!current()) return;
  for (const report of reports) {
    const where = report.branch ? ` · branch ${report.branch} at ${String(report.commit ?? "").slice(0, 12)}` : "";
    view.append(el("p", { class: `perf-tally${report.passed ? "" : " bad"}` },
      el("strong", { class: "mono", text: report.check }),
      `: ${report.passed ? "✓ Passed" : "✗ Failed"} · ${report.tool ?? "no results"}${where} · ${stamp(report.at * 1000)}`));
    const base = report.baseline;
    view.append(el("p", { class: "muted small", text: base
      ? `Compared with commit ${base.commit.slice(0, 12)} (${base.source === "pinned" ? "the owner's pinned baseline" : `the ${base.branch} branch's last run`}, ${stamp(base.at * 1000)}); a regression beyond ${report.margin_percent}% fails.`
      : `No baseline yet: the main branch's first run becomes it. A regression beyond ${report.margin_percent}% fails.` }));
    const u = report.usage;
    if (u) {
      view.append(el("p", { class: "muted small", text: `${u.service ? "Service" : "Check"}: CPU ${u.cpu_avg_percent}% average, ${u.cpu_peak_percent}% peak (of one core); memory ${perfBytes(u.memory_avg_bytes)} average, ${perfBytes(u.memory_peak_bytes)} peak.` }));
    }
    if (report.findings?.length) {
      view.append(el("ul", { class: "perf-findings", "aria-label": "What missed" },
        ...report.findings.map((f) => el("li", {}, el("span", { class: "perf-kind", text: f.kind === "slo" ? "✗ SLO" : "✗ Regression" }), ` ${f.text}`))));
    }
    for (const error of report.errors ?? []) view.append(el("pre", { class: "e2e-error", tabindex: "0", text: error }));
    for (const note of report.notes ?? []) view.append(el("p", { class: "muted small", text: note }));
    const rows = perfRows(report);
    if (rows.length) {
      view.append(
        perfChart({ title: "Latency", rows, mark: "p95_ms", format: perfMs, bars: [
          { key: "p50_ms", cls: "p50", label: "p50" }, { key: "p95_ms", cls: "p95", label: "p95" }, { key: "p99_ms", cls: "p99", label: "p99" }] }),
        perfChart({ title: "Throughput", rows, mark: "throughput", format: perfRate, bars: [{ key: "throughput", cls: "p95", label: "Throughput" }] }),
        perfChart({ title: "Error rate", rows, mark: "error_rate", format: perfErrors, bars: [{ key: "error_rate", cls: "errors", label: "Error rate" }] }),
        perfTable(report));
    }
    if (report.profile) {
      view.append(el("details", { class: "worker-log" }, el("summary", { text: "Profile" }),
        el("pre", { tabindex: "0", text: report.profile })));
    }
    if (report.analysis) view.append(perfAnalysisNode(id, report));
  }
}

/** Saves a screenshot, trace or video an e2e check kept with run `runId`. */
async function downloadE2eFile(runId, file, button) {
  if (buttonBusy(button)) return;
  const restore = markBusy(button);
  try {
    if (authLost) throw new Error(SESSION_ENDED);
    const res = await limitedFetch(`/api/runs/${encodeURIComponent(runId)}/e2e/${encodeURIComponent(file.sha256)}`,
      { headers: { Authorization: `Bearer ${token}` } });
    if (res.status === 401) {
      showAuthError();
      throw new Error(SESSION_ENDED);
    }
    if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || `${res.status} ${res.statusText}`);
    const url = URL.createObjectURL(await res.blob());
    const link = el("a", { href: url, download: file.name, hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
    toast(`Saved ${file.name}`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    restore();
  }
}

/** Saves run `id`'s run.json: anyone can re-check its signatures with
 * `proofkin runs verify --file`, without trusting this agent. */
async function downloadRun(id, button) {
  if (buttonBusy(button)) return;
  const restore = markBusy(button);
  try {
    if (authLost) throw new Error(SESSION_ENDED);
    const res = await limitedFetch(`/api/runs/${encodeURIComponent(id)}/file`, { headers: { Authorization: `Bearer ${token}` } });
    if (res.status === 401) {
      showAuthError();
      throw new Error(SESSION_ENDED);
    }
    if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || `${res.status} ${res.statusText}`);
    const url = URL.createObjectURL(await res.blob());
    const link = el("a", { href: url, download: `${id}.json`, hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
    toast(`Saved ${id}.json; anyone can check it with: proofkin runs verify --file ${id}.json`);
  } catch (err) {
    toast(err.message, "error");
  } finally {
    restore();
  }
}

/** The work of run `runId` a pull request can be opened from (`works`, see
 * GET /api/runs/ID): a button for each, or why it can't be now, and one to go on from it. */
function renderRunPulls(runId, works) {
  const box = $("#run-pulls");
  box.hidden = !works.length;
  box.replaceChildren(...(works.length ? [el("h3", { text: "Its work" })] : []),
    ...works.map((w) => el("div", { class: "run-pull" },
      el("button", {
        type: "button", class: "btn small", disabled: Boolean(w.why),
        "aria-label": `Open a pull request of step ${w.step}'s work`,
        onclick: (e) => openPullDialog(runId, w, e.currentTarget),
      }, "Open pull request…"),
      el("button", {
        type: "button", class: "btn small",
        "aria-label": `Plan new work that starts from step ${w.step}'s work`,
        title: "A plan whose step starts from this work, merged or not (base=)",
        onclick: () => planFromWork(runId, w),
      }, "Build on it…"),
      el("span", { class: "muted small" }, `Step ${w.step}: branch `, el("span", { class: "mono", text: w.branch }),
        ` of ${w.peer}'s clone of `, el("span", { class: "mono", text: w.folder }),
        w.why ? `; no pull request now: ${w.why}.` : w.approval ? `; ${w.peer} approves a pull request first.` : "."))));
}

/** `link` if it is a web address (http or https), else null: a source's link is what Work IQ
 * said, so nothing else (a script, or a Microsoft Graph path) becomes a link. */
function webAddressOf(link) {
  if (!link) return null;
  try {
    const url = new URL(link);
    return url.protocol === "https:" || url.protocol === "http:" ? url.href : null;
  } catch {
    return null;
  }
}

/** Where the Microsoft 365 work context of a run's steps came from (`steps`, see
 * GET /api/runs/ID): for each step that had some, how many results were kept, with their
 * labels, and withheld, and its sources. Never what they said: the run doesn't answer it. */
function renderRunWorkiq(steps) {
  const box = $("#run-workiq");
  box.hidden = !steps.length;
  box.replaceChildren(...(steps.length ? [
    el("h3", { text: "Microsoft 365 work context" }),
    el("p", { class: "muted small", text: "Where each step's work context came from. What it said isn't shown here." }),
  ] : []), ...steps.map((w) => el("div", { class: "run-workiq-step" },
    el("p", { class: "small" }, el("strong", { text: `Step ${w.step}` }),
      ` · Microsoft 365: ${workiqCounts(w.kept, w.labels, w.withheld)}`,
      w.fallback_note ? `. ${w.fallback_note}` : ""),
    w.sources?.length ? el("ul", { class: "run-workiq-sources", "aria-label": `Step ${w.step}'s sources` },
      ...w.sources.map((s) => {
        const title = s.title || "Untitled";
        const href = webAddressOf(s.link);
        const about = [s.kind, m365Label(s.label), href ? null : s.link].filter(Boolean).join(" · ");
        return el("li", {},
          href ? externalLink(href, title, `${title} in Microsoft 365`, { rel: "noopener noreferrer" }) : el("span", { text: title }),
          about ? el("span", { class: "muted", text: ` · ${about}` }) : null);
      })) : null)));
}

/** A plan whose step starts from the work of step `work.step` of run `runId` (base=),
 * merged or not: you say what to do. */
function planFromWork(runId, work) {
  const todo = "What to do";
  const line = `next @${work.peer}:${work.folder} base=${runId}:${work.step} ${todo}`;
  $("#run-dialog").close();
  document.querySelector('[data-mode="plan"]')?.click();
  const input = $("#composer-input");
  input.value = line;
  state.playbook = null;
  renderPlanExplain();
  schedulePlanCheck();
  input.focus();
  input.setSelectionRange(line.length - todo.length, line.length);
  toast(`A plan that starts from step ${work.step}'s work: say what to do next, then run it`);
}

// The run and its work the pull request dialog asks to open, and what opened it.
let pullAsk = null;

function openPullDialog(runId, work, opener) {
  prepareDialog("#pull-dialog");
  pullAsk = { runId, work };
  $("#pull-form").reset();
  $("#pull-h").textContent = `Open a pull request of step ${work.step}`;
  $("#pull-intro").replaceChildren(`${work.peer}'s agent pushes branch `, el("span", { class: "mono", text: work.branch }),
    " (commit ", el("span", { class: "mono", text: work.commit }), ") of its clone of ", el("span", { class: "mono", text: work.folder }),
    ` and opens the pull request with ${work.peer}'s GitHub account, with the run's sign-offs on the work`
    + `${work.approval ? `, once ${work.peer} approves it` : ""}. You follow it under Tasks until it is merged.`);
  $("#pull-title").value = work.title;
  $("#pull-error").textContent = "";
  $("#pull-dialog").addEventListener("close", () => {
    if (opener.isConnected) opener.focus({ preventScroll: true });
  }, { once: true });
  $("#pull-dialog").showModal();
  $("#pull-title").focus();
}

async function submitPull(e) {
  e.preventDefault();
  if (!pullAsk) return;
  const { runId, work } = pullAsk;
  const title = $("#pull-title").value.trim();
  if (!title) {
    $("#pull-error").textContent = "Give the pull request a title.";
    $("#pull-title").focus();
    return;
  }
  const button = $("#pull-submit");
  if (buttonBusy(button)) return;
  const restore = markBusy(button, "Opening…");
  try {
    const res = await api(`/api/runs/${encodeURIComponent(runId)}/pull-request`, {
      method: "POST",
      body: JSON.stringify({ step: work.step, title, reviewers: $("#pull-reviewers").value.trim() || null }),
    });
    $("#pull-dialog").close();
    $("#run-dialog").close();
    const asked = res.reviewers?.length ? `; it asks ${res.reviewers.join(", ")} to review it` : "";
    toast(`Asked ${work.peer} to open the pull request${res.approval ? ` once ${work.peer} approves it` : ""}${asked}. Follow it under Tasks.`);
  } catch (err) {
    $("#pull-error").textContent = err.message;
  } finally {
    restore();
  }
}

