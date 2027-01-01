// Proofkin web UI: resuming a plan run that stopped (src/resume.rs). What resuming it reuses
// and runs as each failed step goes on, the request that asks for it, and what a plan's card
// in Tasks and the evidence run dialog say of it: the run it resumes, the run that resumes
// it, and Resume… while it can be resumed. And the Resume… dialog. The pure helpers at the
// top are tested in node (tests/resume.test.cjs), and so is the dialog's timeout for each step
// that runs again, on a fake page (tests/step_timeout.test.cjs), and its model and effort
// (tests/resume_model.test.cjs), which it lists with ui/models.js; the rest uses app.js helpers
// ($, el, api, toast, openRun) when it runs.
"use strict";

const resumeCount = (n) => `${n} step${n === 1 ? "" : "s"}`;

/** Words as "a", "a and b" or "a, b and c". */
function resumeAnd(words) {
  return words.length < 3 ? words.join(" and ") : `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}`;
}

/** `secs` in words, as the boss says how long a step ran: "45 s", "4 min 5 s", "16 min",
 * "1 h", "1 h 5 min". */
function resumeSpan(secs) {
  if (secs < 60) return `${secs} s`;
  if (secs < 600) return secs % 60 ? `${Math.floor(secs / 60)} min ${secs % 60} s` : `${secs / 60} min`;
  const mins = Math.floor((secs + 30) / 60);
  const [h, m] = [Math.floor(mins / 60), mins % 60];
  return h === 0 ? `${m} min` : m === 0 ? `${h} h` : `${h} h ${m} min`;
}

/** A timeout of `secs` as a plan writes it (timeout=): "45s", "90m", "2h", "1d". */
function resumeTimeoutText(secs) {
  if (secs % 86400 === 0) return `${secs / 86400}d`;
  if (secs % 3600 === 0) return `${secs / 3600}h`;
  return secs % 60 === 0 ? `${secs / 60}m` : `${secs}s`;
}

/** What the dialog says of failed step `f` (of `preview.failed`) when its timeout cancelled it
 * (#1629): its timeout, and how long it ran and had waited at its peer, where its run said
 * (an older release's didn't). Null for any other failure. */
function resumeTimedOutText(f) {
  if (!f.timed_out) return null;
  const timeout = f.timeout_secs == null ? "Its timeout" : `Its timeout=${resumeTimeoutText(f.timeout_secs)}`;
  const { ran_secs: ran, waited_secs: waited } = f.timed_out;
  return ran == null || waited == null ? `${timeout} cancelled it.`
    : `${timeout} cancelled it: it ran ${resumeSpan(ran)} and had waited ${resumeSpan(waited)}.`;
}

/** What the dialog says failed step `f` took the last time it ran, from its run's ledger
 * (#2535): on which peer, how long, and its model's and its checks' time, so a timeout can be
 * chosen to fit. Null when the ledger has none. */
function resumeLastRunText(f) {
  const last = f.last_run;
  if (!last) return null;
  const attempts = last.attempts ? `, in ${last.attempts} attempt${last.attempts === 1 ? "" : "s"}` : "";
  return `Last time it took ${resumeSpan(last.took_secs)} on ${last.member}: `
    + `${resumeSpan(last.model_secs)} of model time and ${resumeSpan(last.checks_secs)} of checks${attempts}.`;
}

/** What the dialog and a step's card say of the unfinished work a timeout cut short (#4837), from
 * the step's `kept_work`: { edits, member, how, reason, unless_back, elsewhere }. By `how`, the
 * step goes on from it on the member that kept it ("member") or from a patch of it ("patch"), or
 * starts over ("over"), with why: with `unless_back`, only if that member is still away as it
 * starts, and with `elsewhere`, only where it would run now. Null without any. */
function resumeKeptText(kept) {
  if (!kept) return null;
  const work = resumeKeptWork(kept);
  switch (kept.how) {
    case "member": return `Goes on from ${work}`;
    case "patch": return `Goes on from ${work}, handed on as a patch`;
    case "over": {
      const why = (kept.reason ?? "").trim().replace(/\.$/, "");
      if (kept.unless_back) return `Goes on from ${work} if ${kept.member} is back in time. If not, it starts over${why ? `: ${why}` : ""}`;
      return `Starts over, without ${kept.edits ? "the " : ""}${work}${why ? `: ${why}` : ""}`;
    }
    default: return null;
  }
}

/** The unfinished work `kept` is of, and where: "87 edits kept on w1". Its edits are 0 when only
 * the files they changed are known. */
function resumeKeptWork(kept) {
  if (!kept.edits) return `the work kept on ${kept.member}`;
  return `${kept.edits} edit${kept.edits === 1 ? "" : "s"} kept on ${kept.member}`;
}

/** Whether a step starts over without `kept`, its kept work, once sent to `on` (where it ran if
 * empty): not one that goes on from it if the member that kept it is back in time, nor one that
 * may elsewhere (`elsewhere`). */
function resumeKeptIsLost(kept, on) {
  return kept.how === "over" && !kept.unless_back && !(kept.elsewhere && on);
}

/** What the dialog says under step `s` (of resumeKeptSteps) with `choice`: what it goes on from
 * where it ran, or without which it starts over, once that is chosen. Sent to another place, only
 * its start tells whether it can. */
function resumeKeptHint(s, choice) {
  const lost = resumeKeptIsLost(s.kept, choice.on);
  if (choice.over && !lost) return `${resumeKeptText({ ...s.kept, how: "over", reason: null, unless_back: false })}.`;
  if (!choice.on || lost) return `${resumeKeptText(s.kept)}.`;
  return `On ${choice.on}, it goes on from ${resumeKeptWork(s.kept)} if it can. If not, it starts over and its card says why.`;
}

/** The steps of `preview` that run again and have kept work (#4837), in plan order, each
 * { step, status, kept }: `kept` as the agent says it, or starting over for the reason the work
 * `choices` send back has it. */
function resumeKeptSteps(preview, choices = {}) {
  const sent = resumeSentBack(preview, choices);
  return preview.steps.filter((s) => preview.runs.includes(s.step) && resumeKeptText(s.kept_work))
    .map((s) => {
      const lost = resumeKeptIsLost(s.kept_work, resumeChoice(choices, s.step).on);
      const reason = lost ? null : resumeKeptOutdated(s, sent);
      const kept = reason ? { ...s.kept_work, how: "over", reason, unless_back: false, elsewhere: false } : s.kept_work;
      return { step: s.step, status: s.status, kept };
    });
}

/** Why step `s` (of `preview.steps`), which has kept work, starts over once the failed steps
 * `sent` send their work back, as src/resume/kept_work.rs decides it: a step whose work it builds
 * on (`apply`) runs again, or its own work or the work it found problems in is done again. Null if
 * it goes on from it all the same. */
function resumeKeptOutdated(s, sent) {
  const source = (s.apply ?? []).find((id) => sent.some((f) => f.runs_if_sent_back.includes(id)));
  if (source) return `step ${source}, whose work it builds on, runs again`;
  if (sent.some((f) => f.step === s.step)) return "the work it found problems in is done again first";
  const again = sent.find((f) => f.send_back.includes(s.step));
  return again ? `it is done again, told what ${again.step} found` : null;
}

/** The steps whose kept work `choices` leave aside: Start over instead is chosen for them, and
 * the work sent back doesn't have them start over anyway. */
function resumeStartOver(preview, choices) {
  return resumeKeptSteps(preview, choices)
    .filter((s) => {
      const { on, over } = resumeChoice(choices, s.step);
      return over && !resumeKeptIsLost(s.kept, on);
    })
    .map((s) => s.step);
}

/** Whether failed step `f` can run again with a new timeout: every step but an availability
 * step (#2535). */
function resumeTakesTimeout(f) {
  return f.takes_timeout !== false;
}

/** The timeout the dialog fills in for failed step `f` (#2535): the one it ran with, or for a
 * step its timeout cancelled, twice that (at most 7d). Empty for a step that has none. */
function resumeTimeoutFill(f) {
  if (f.timeout_secs == null) return "";
  return resumeTimeoutText(f.timed_out ? Math.min(f.timeout_secs * 2, 7 * 86400) : f.timeout_secs);
}

/** The peers failed step `f` may run on at `on` (empty: where it ran), whose models the dialog
 * lists: the peer, or the squad's online members that share the folder, that serve its
 * provider. */
function resumeModelAgents(f, on) {
  const place = on || f.on;
  const agents = stepAgents(place, f.provider);
  const at = place.indexOf(":");
  if (!place.startsWith("#") || at < 0) return agents;
  return agents.filter((p) => p.shares?.some((s) => s.name === place.slice(at + 1)));
}

/** Those of `agents` that failed step `f` can go to on `model`: the ones that list it or allow
 * any. All of them when no model is named, or none of them offers it. */
function resumeModelTakers(agents, provider, model) {
  const takers = agents.filter((agent) => {
    const menu = modelMenu([agent], provider);
    return !model || menu.other || menu.models.some((m) => sameModel(m.id, model));
  });
  return takers.length ? takers : agents;
}

/** effortChoices for a task on `model` that goes to one of `agents`: a level is one that some
 * single agent both allows and has the model support. */
function resumeEffortChoices(agents, provider, menu, model) {
  const pick = effortChoices(menu, model);
  if (agents.length < 2) return pick;
  const each = agents.map((agent) => effortChoices(modelMenu([agent], provider), model).levels);
  return { ...pick, levels: pick.levels.filter((e) => each.some((levels) => levels.includes(e))) };
}

/** The Model and Reasoning lists of failed step `f` with `choice` (#3830), from what the peer or
 * squad it runs on then offers: a squad's levels are those of its members that take the model.
 * The first choice of each keeps what it ran with, else its peer's default; a model or effort
 * chosen before that isn't offered now is dropped. A kept effort shows as the model takes it. `named`: the models offered; `other`: one may be typed. */
function resumeModelPick(f, choice) {
  const agents = resumeModelAgents(f, choice.on);
  const menu = modelMenu(agents, f.provider);
  const theirs = agents.length > 1 || (choice.on || f.on).startsWith("#") ? "Each peer's default" : "Its default";
  const asRan = (value, offered) => `${value} (as it ran${offered ? "" : ", not offered here"})`;
  const kept = f.model ?? menu.defaultModel;
  const listed = Boolean(f.model) && menu.models.some((m) => sameModel(m.id, f.model));
  const rest = menu.models.filter((m) => !kept || !sameModel(m.id, kept));
  const models = [
    { value: "", text: f.model ? asRan(f.model, listed || menu.other) : kept ? `${kept} (default)` : theirs },
    ...modelOptionData(rest),
    ...(menu.other ? [{ value: OTHER_MODEL, text: "Another model…" }] : []),
  ];
  const model = choice.model === OTHER_MODEL && menu.other ? OTHER_MODEL
    : rest.find((m) => choice.model && sameModel(m.id, choice.model))?.id ?? "";
  const onModel = namedModel(model, choice.name ?? "") || f.model;
  const takers = resumeModelTakers(agents, f.provider, onModel);
  const theirMenu = modelMenu(takers, f.provider);
  const pick = resumeEffortChoices(takers, f.provider, theirMenu, onModel);
  const ran = f.effort?.toLowerCase() ?? null;
  const allowed = !ran || theirMenu.efforts.includes(ran);
  const fits = ran && allowed && !pick.fixed && !pick.levels.includes(ran) ? fitEffort(ran, pick.levels) : null;
  const first = pick.fixed ? "None for this model" : !ran ? effortDefaultText(takers, f.provider, pick, false)
    : fits ? `${fits} (nearest to ${ran}, as it ran)` : asRan(ran, allowed);
  const levels = pick.levels.filter((e) => e !== (ran ? fits ?? ran : pick.fitted));
  return {
    models, model, named: menu.models.length, other: menu.other,
    efforts: [{ value: "", text: first }, ...levels.map((e) => ({ value: e, text: e }))],
    effort: levels.includes(choice.effort) ? choice.effort : "", fixed: pick.fixed,
  };
}

/** The model and effort failed step `f` asks for with `choice` (#3830): those chosen that differ
 * from what it ran with. Another model… with no name asks for an empty one, which the agent
 * refuses, so it isn't resumed on the old model unnoticed. */
function resumeModelAsk(f, choice) {
  if (!f.takes_model) return {};
  const model = namedModel(choice.model ?? "", choice.name ?? "");
  const changed = choice.model && !(f.model && sameModel(model, f.model));
  const effort = choice.effort && choice.effort !== f.effort?.toLowerCase() ? choice.effort : "";
  return { ...(changed ? { model } : {}), ...(effort ? { effort } : {}) };
}

/** How failed step `step` goes on, from `choices` (by step): { how: "again" | "send_back",
 * on, timeout, model, name, effort, over }, `over` once Start over instead is chosen (#4837),
 * `on` empty where it ran, and `timeout` as typed: unset,
 * the one the dialog filled in (resumeTimeoutFill); empty, the one it ran with. `model` and
 * `effort` are the lists' values, empty for what it ran with, and `name` the model typed for
 * Another model…. Unchosen, it runs again where it ran. */
function resumeChoice(choices, step) {
  return { how: "again", on: "", ...(choices?.[step] ?? {}) };
}

/** The failed steps of `preview` that `choices` send their work back from (one with no
 * model work before it to send back runs again). */
function resumeSentBack(preview, choices) {
  return preview.failed.filter((f) => f.send_back.length && resumeChoice(choices, f.step).how === "send_back");
}

/** Why step `s` (of `preview.steps`) runs, with `sent` the failed steps sending their work
 * back and `running` every step that runs. */
function resumeWhy(preview, s, choices, sent, running) {
  const finders = sent.filter((f) => f.send_back.includes(s.step)).map((f) => f.step);
  if (finders.length) return `done again from its earlier work, told what ${resumeAnd(finders)} found`;
  const failed = preview.failed.find((f) => f.step === s.step);
  if (failed) {
    const choice = resumeChoice(choices, s.step);
    if (sent.includes(failed)) return "failed: runs again on the new work";
    if (failed.pull_request) {
      return `follows pull request #${failed.pull_request}${choice.on ? ` on ${choice.on.slice(1)}` : ""}`;
    }
    const status = failed.cancelled ? "cancelled" : "failed";
    return failed.movable && choice.on && choice.on !== failed.on
      ? `${status}: runs again on ${choice.on}` : `${status}: runs again`;
  }
  if (s.status === "skipped") return "didn't run";
  if (s.status === "cancelled") return "cancelled: runs again";
  if (s.status !== "done") return "didn't finish";
  const after = (s.after ?? []).filter((d) => running.has(d));
  return after.length ? `runs again after ${resumeAnd(after)}` : "runs again";
}

/** What resuming reuses and runs, from `preview` (GET /api/runs/ID/resume-preview, see
 * src/resume.rs Resumed::preview_summary) when each failed step goes on as `choices` say: the steps
 * reused and those that run, in plan order, each with why it runs. A step whose work is
 * sent back runs, and so do the steps after it. */
function resumeLists(preview, choices = {}) {
  const sent = resumeSentBack(preview, choices);
  const running = new Set([...preview.runs, ...sent.flatMap((f) => f.runs_if_sent_back)]);
  const reused = [];
  const runs = [];
  for (const s of preview.steps) {
    if (running.has(s.step)) runs.push({ step: s.step, why: resumeWhy(preview, s, choices, sent, running) });
    else reused.push(s.step);
  }
  return { reused, runs };
}

/** Whether `choices` send some failed step's work back: the note is for the steps done
 * again then. */
function resumeSendsBack(preview, choices = {}) {
  return resumeSentBack(preview, choices).length > 0;
}

/** The body of POST /api/runs/ID/resume for `choices`: each failed step that sends its work
 * back, or that runs again on another peer or folder than where it ran, or with another
 * timeout than it ran with (any step but an availability step, #1629, #2535), or another model
 * or effort (a step that runs a model, #3830); one that runs again as it ran isn't named. And
 * `note` while some step sends its work back, and `start_over`, the steps that leave their kept
 * work aside (#4837), when there are any. */
function resumeAsk(preview, choices = {}, note = "") {
  const steps = {};
  for (const f of preview.failed) {
    const choice = resumeChoice(choices, f.step);
    if (choice.how === "send_back" && f.send_back.length) {
      steps[f.step] = { how: "send_back" };
      continue;
    }
    const on = f.movable && choice.on && choice.on !== f.on ? choice.on : "";
    const typed = resumeTakesTimeout(f) ? (choice.timeout ?? resumeTimeoutFill(f)).trim() : "";
    const timeout = f.timeout_secs != null && typed === resumeTimeoutText(f.timeout_secs) ? "" : typed;
    const changes = { ...(on ? { on } : {}), ...(timeout ? { timeout } : {}), ...resumeModelAsk(f, choice) };
    if (Object.keys(changes).length) steps[f.step] = { how: "again", ...changes };
  }
  const text = note.trim();
  const over = resumeStartOver(preview, choices);
  return {
    steps,
    ...(text && resumeSendsBack(preview, choices) ? { note: text } : {}),
    ...(over.length ? { start_over: over } : {}),
  };
}

/** What Send its work back does for failed step `f` (of `preview.failed`): the steps done
 * again first, and those that run after them. */
function resumeSendBackText(preview, f) {
  const one = f.send_back.length === 1;
  const then = [...f.runs_if_sent_back.filter((s) =>
    s !== f.step && !f.send_back.includes(s) && !preview.runs.includes(s)), f.step];
  return `${one ? "Step" : "Steps"} ${resumeAnd(f.send_back)} ${one ? "is" : "are"} done again first, `
    + `${one ? "from its" : "each from its own"} earlier work, told what ${f.step} found, with your note if you add one; `
    + `then ${resumeAnd(then)} ${then.length === 1 ? "runs" : "run"} again on the new work.`;
}

/** Why failed step `f` can only run again. */
function resumeOnlyAgainText(f) {
  if (f.pull_request) return `It goes on with pull request #${f.pull_request}; it doesn't open a new one.`;
  return f.peer
    ? "It runs again: no model step before it made work it could send back."
    : "It runs again: it never reached a peer, so it found nothing in the work before it.";
}

/** Where failed step `f` can run again, when it can't run elsewhere: why. */
function resumeStaysText(f) {
  if (f.pull_request) {
    if (f.original_online) return "It follows the open pull request from its previous peer.";
    if (f.pull_request_wait) return f.pull_request_wait;
    return "No peer can take over now. The boss watches the pull request for merging only.";
  }
  return f.movable
    ? `It runs on ${f.on} again: no other peer or folder passes the plan check for it now.`
    : `It runs on ${f.on} again: only a model or team step runs elsewhere.`;
}

/** What a plan's card in Tasks says of resuming its run, from its steps' tasks (`steps`),
 * all tasks (`tasks`) and the evidence runs listed (`runs`): its run (`runId`), the run it
 * resumes (`resumes`), the run that resumes it (`resumedBy`), whether that one is still
 * going (`going`), and whether it offers Resume… (`offer`): it ended with a step failed,
 * cancelled or not run, its run was saved and no run resumes it. A team run this agent
 * leads for a peer is the peer's to resume. */
function resumeOffer(steps, tasks, runs = []) {
  const runId = steps.find((s) => s.run)?.run ?? null;
  const plan = steps[0]?.plan;
  const going = (t) => t.status === "running" || t.status === "waiting";
  const resumers = runId ? tasks.filter((t) => t.resumes === runId && t.plan !== plan) : [];
  const resumedBy = resumers.find((t) => t.run)?.run ?? runs.find((r) => r.id === runId)?.resumed_by?.[0] ?? null;
  const stopped = steps.some((s) => ["failed", "cancelled", "skipped"].includes(s.status));
  const isGoing = resumers.some(going);
  const offer = Boolean(runId) && stopped && !steps.some(going) && !steps.some((s) => s.for_peer)
    && !isGoing && !resumedBy;
  return { runId, resumes: steps.find((s) => s.resumes)?.resumes ?? null, resumedBy, going: isGoing, offer };
}

/** What the evidence run dialog says of resuming run `run` (GET /api/runs/ID), with all tasks
 * (`tasks`): the run it resumes, the runs that resume it, whether it offers Resume… (not once
 * a run resumes it: that one goes on from it), and why it can't be resumed, unless every
 * step is done. A team run this agent led for a peer's team step is that peer's to resume,
 * with the plan the step is in. */
function resumeRunState(run, tasks = []) {
  const refused = run.resume_refused ?? null;
  const resumedBy = run.summary?.resumed_by ?? [];
  const lead = tasks.find((t) => t.for_peer && t.run && t.run === run.summary?.id)?.for_peer ?? null;
  return {
    resumes: run.summary?.resumes ?? null,
    resumedBy,
    offer: Boolean(run.can_resume) && !resumedBy.length && !lead,
    why: lead && (run.can_resume || refused)
      ? `it ran ${lead}'s team step, so ${lead} resumes the plan that step is in` : refused,
  };
}

/** The failed steps of failed step `task`'s run, still going, that offer Try again when the
 * run stops (#2961), from all tasks (`tasks`), in plan order; `task` among them. */
function resumeQueueSteps(task, tasks = []) {
  const run = task.retry?.run ?? task.run;
  const offered = tasks.filter((s) => s.plan === task.plan && (s.retry?.run ?? s.run) === run && s.retry?.kind === "offer"
    && (s.status === "failed" || s.status === "cancelled"));
  return offered.some((s) => s.id === task.id) ? offered : [task, ...offered];
}

/** Whether failed step `s`'s timeout cancelled it (#2961): its retry carries that timeout, from
 * which a queued resume's new timeout is written. */
function resumeQueueTimedOut(s) {
  return Number(s.retry?.timeout_secs) > 0;
}

/** Whether failed step `s` may send its work back: its retry names the model steps before it
 * that made work, which the resume does again (#2961). */
function resumeQueueSendsBack(s) {
  return Boolean(s.retry?.send_back?.length);
}

/** Whether failed step `s` has unfinished work a timeout cut short, which the resume goes on from
 * (#4837): so does one that failed otherwise since, though it can't be tried again now. */
function resumeQueueHasKept(s) {
  return s.retry?.kept === true;
}

/** How failed step `s` goes on when the run stops (#2961), from `choices` (by step):
 * { how: "again" | "send_back", factor }, as its retry suggests unless chosen: a step its
 * timeout cancelled runs again with twice the time, or as much more as its retry says. */
function resumeQueueChoice(choices, s) {
  const suggested = Number(s.retry?.time_factor);
  const factor = resumeQueueTimedOut(s) ? (suggested > 1 ? suggested : 2) : 1;
  const how = s.retry?.mode === "send_back" && resumeQueueSendsBack(s) ? "send_back" : "again";
  return { how, factor, ...(choices?.[s.step] ?? {}) };
}

/** The body of POST /api/runs/ID/queued-resume for step `s` as `choices` say (#2961), the
 * body POST /api/runs/ID/resume takes: { steps: { [step]: { how: "send_back" } } }, or
 * { how: "again" } with, for a step its timeout cancelled, the timeout it ran with times the
 * factor chosen (at most 7d): the same time included, as the resume would otherwise give it
 * the plan's timeout, not the more an automatic resume gave it. With Start over instead chosen
 * for a step with kept work, start_over names it (#4837). */
function resumeQueueAsk(s, choices = {}) {
  const choice = resumeQueueChoice(choices, s);
  if (choice.how === "send_back" && resumeQueueSendsBack(s)) return { steps: { [s.step]: { how: "send_back" } } };
  const factor = Math.max(Number(choice.factor) || 1, 1);
  const timeout = resumeQueueTimedOut(s)
    ? resumeTimeoutText(Math.min(Number(s.retry.timeout_secs) * factor, 7 * 86400)) : null;
  const over = resumeQueueHasKept(s) && choice.over;
  return {
    steps: { [s.step]: { how: "again", ...(timeout ? { timeout } : {}) } },
    ...(over ? { start_over: [s.step] } : {}),
  };
}

// ---------- the links, the Resume… buttons and the dialog ----------
/** The Resume… dialog: the run, what resuming it would do (null: it can't be resumed), how
 * each failed step goes on, the latest check of each step's places on another model or effort
 * (`placing`, by step; its `settings` null once ended), and what opened it. In queue mode (`queue`, #2961) it queues a
 * resume of a run still going instead: { url, plan, steps }, the failed steps it offers. */
const resumeDialog = { run: null, preview: null, request: null, choices: {}, placing: {}, opener: null, queue: null };

/** A button opening evidence run `id`, read as its id. */
function resumeRunLink(id) {
  return el("button", {
    type: "button", class: "btn link small", "aria-label": `Open evidence run ${id}`, onclick: () => openRun(id),
  }, id);
}

/** A plan card's line on its run's resuming (`r`, see resumeOffer), or null. */
function resumeCardLine(r) {
  const parts = [];
  if (r.resumes) parts.push("Resumes evidence run ", resumeRunLink(r.resumes));
  if (r.going) parts.push(parts.length ? " · " : "", "Being resumed now: its new run is going");
  else if (r.resumedBy) parts.push(parts.length ? " · " : "", "Resumed by run ", resumeRunLink(r.resumedBy));
  return parts.length ? el("p", { class: "task-meta plan-resume" }, ...parts) : null;
}

/** The Resume… button of a stopped run (`runId`);
 * `continuedBy`, a plan going on that builds on the run's work (see planContinuedBy), which
 * it names and asks about first. A run a later plan superseded (planSupersededBy, #2785) is no
 * longer needed: it asks first too. */
function resumeButton(runId, continuedBy = null) {
  return el("button", {
    "data-icon": "run",
    type: "button", class: "btn small", "aria-label": `Resume evidence run ${runId}`,
    title: "A new run of the same plan: what finished is reused, the rest runs",
    onclick: async (e) => {
      const opener = e.currentTarget;
      const superseded = typeof planSupersededBy === "function" ? planSupersededBy(runId) : null;
      if (continuedBy != null) {
        if (!await planContinuedConfirm(continuedBy, runId)) return;
      } else if (superseded && !await planSupersededConfirm(superseded, runId)) return;
      await openResumeDialog(runId, opener);
    },
  }, "Resume…");
}

/** Use the saved results when moving a waiting step, as for any stopped run. Stopping the run
 * can't be undone, so it asks first; then `button` is busy (#2670) until Resume opens. */
async function resumeWaitingStep(task, button) {
  if (buttonBusy(button)) return;
  if (!await confirmDialog({
    title: `Move step ${task.step}?`,
    body: `This stops plan ${task.plan}'s current run: the steps it hasn't finished don't run in it. Its finished steps are kept, and Resume reuses them. In Resume, choose where step ${task.step} runs next.`,
    confirm: "Stop and open Resume",
    irreversible: true,
  })) return;
  try {
    await busyButton(button, "Stopping…", async () => {
      const { run } = await api(`/api/tasks/${task.id}`, { method: "DELETE" });
      if (!run) throw new Error("This plan stopped but has no saved run to resume.");
      return openResumeDialog(run, button, task.step);
    });
  } catch (err) {
    toast(err.message, "error");
  }
}

/** The evidence run dialog's line on resuming run `id` (`run`: GET /api/runs/ID): the run it
 * resumes and the runs that resume it, and Resume… while it can be resumed, else why not. */
function renderRunResume(id, run) {
  const st = resumeRunState(run, state.tasks);
  const parts = [];
  if (st.resumes) parts.push(el("span", {}, "Resumes evidence run ", resumeRunLink(st.resumes)));
  if (st.resumedBy.length) {
    parts.push(el("span", {}, "Resumed by run ", ...st.resumedBy.flatMap((r, i) => [i ? ", " : null, resumeRunLink(r)])));
  }
  if (st.offer) parts.push(resumeButton(id));
  if (st.why) parts.push(el("span", { class: "muted small", text: `It can't be resumed: ${st.why.replace(/\.$/, "")}.` }));
  $("#run-resume").replaceChildren(...parts);
  $("#run-resume").hidden = !parts.length;
}

/** Preview anew each time: which peers can take a step may have changed since the last opening. */
async function openResumeDialog(runId, opener, moveStep = null) {
  const dialog = prepareDialog("#resume-dialog");
  const request = new AbortController();
  Object.assign(resumeDialog, { run: runId, preview: null, request, choices: {}, placing: {}, opener, queue: null });
  $("#resume-form").reset();
  $("#resume-note").readOnly = false;
  $("#resume-h").textContent = `Resume run ${runId}`;
  resumeDialogMode(false);
  $("#resume-error").textContent = "";
  const submit = $("#resume-submit");
  submit.setAttribute("aria-disabled", "true");
  submit.setAttribute("aria-describedby", "resume-loading");
  renderResumeSteps();
  renderResumeLists();
  dialog.showModal();
  $("#resume-cancel").focus();

  const path = `/api/runs/${encodeURIComponent(runId)}/resume-preview`;
  let preview;
  try {
    // Don't share a page load's read, even if it is still in flight.
    preview = await api(path, {
      cache: "no-store", answered: {}, signal: request.signal,
    });
  } catch (err) {
    preview = { refused: err.message };
  }
  if (!dialog.open || resumeDialog.request !== request) return false;
  $("#resume-loading").hidden = true;
  if (preview?.refused || ![preview?.steps, preview?.runs, preview?.failed].every(Array.isArray)) {
    $("#resume-error").textContent = preview?.refused || "The agent didn't return a resume preview.";
    submit.setAttribute("aria-describedby", "resume-error");
    return false;
  }
  resumeDialog.preview = preview;
  submit.removeAttribute("aria-disabled");
  submit.removeAttribute("aria-describedby");
  // An older agent includes the complete places list (possibly empty) in this answer.
  const loading = preview.placements_pending ? el("p", {
    class: "muted small", role: "status", text: "Checking other peers and folders…",
  }) : null;
  renderResumeSteps(loading);
  renderResumeLists();
  if (loading) loadResumePlacements(path, request, loading, moveStep);
  else focusResumePlace(moveStep);
  return true;
}

/** Only Move step takes focus, and only if the user left it on Cancel. */
function focusResumePlace(step) {
  if (step && document.activeElement === $("#resume-cancel")) {
    document.getElementById(`resume-on-${step}`)?.focus();
  }
}

/** Holds the steps' choices and the note as they are, or lets them be edited again. The note is
 * read-only, not disabled, so that it keeps the focus. */
function holdResumeFields(held) {
  for (const field of $("#resume-failed").querySelectorAll("fieldset")) field.disabled = held;
  $("#resume-note").readOnly = held;
}

/** Fill only the places: the owner may already be editing a timeout or sending work back. */
async function loadResumePlacements(path, request, loading, moveStep) {
  const { failed } = resumeDialog.preview;
  let answer;
  try {
    answer = await api(`${path}/placements`, { cache: "no-store", answered: {}, signal: request.signal });
  } catch (err) {
    answer = { error: err.message };
  }
  if (!$("#resume-dialog").open || resumeDialog.request !== request) return;
  if (answer?.refused) {
    resumeDialog.preview = null;
    loading.remove();
    $("#resume-lists").replaceChildren();
    $("#resume-intro").hidden = true;
    holdResumeFields(true);
    $("#resume-submit").setAttribute("aria-disabled", "true");
    $("#resume-submit").setAttribute("aria-describedby", "resume-error");
    $("#resume-error").textContent = answer.refused;
    return;
  }
  // Match by step, not by the order in which the plan checks finished.
  const rows = Array.isArray(answer?.failed) ? answer.failed : [];
  const byStep = new Map(rows.map((row) => [row?.step, row]));
  const movable = failed.filter((f) => f.movable);
  const complete = movable.every((f) => {
    const row = byStep.get(f.step);
    return Array.isArray(row?.places) && row.places.every((p) => typeof p === "string")
      && (!f.pull_request || typeof row.original_online === "boolean");
  });
  if (answer?.error || !complete || byStep.size !== rows.length) {
    const error = answer?.error || "The agent didn't return the placement choices.";
    loading.replaceWith(el("p", {
      class: "form-error", role: "alert", text: `Couldn't check other peers and folders: ${error}`,
    }));
    return;
  }
  for (const f of movable) {
    // A model or effort chosen meanwhile has its own check, which says where it runs.
    if (resumeDialog.placing[f.step]?.settings != null) continue;
    showResumePlaces(f, byStep.get(f.step));
  }
  // The same live region says it: the new choices may be above where a screen reader is.
  loading.textContent = "Finished checking other peers and folders.";
  focusResumePlace(moveStep);
}

/** Shows the places failed step `f` can go to as `row` (of the placements) has them, keeping the
 * one chosen, and the focus on the list, if they are still there. */
function showResumePlaces(f, { places, original_online }) {
  const old = document.getElementById(`resume-place-${f.step}`);
  const focused = document.activeElement?.id === `resume-on-${f.step}`;
  const field = resumePlace({ ...f, places, original_online });
  old.replaceWith(field);
  const list = document.getElementById(`resume-on-${f.step}`);
  if (list) list.value = resumeChoice(resumeDialog.choices, f.step).on;
  if (focused) (list ?? document.getElementById(`resume-model-${f.step}`))?.focus();
}

/** Checks anew where failed step `step` can go once the model or effort chosen for it changed
 * (#3830): the places offered are those that take it on them. A place chosen before that doesn't
 * any more is dropped, and the step's status says so (`said`: of one dropped just before, which
 * took the model chosen with it). */
async function checkResumePlaces(step, said = "") {
  const { preview, run } = resumeDialog;
  const f = preview.failed.find((x) => x.step === step);
  // An older agent's preview has its places from the start, and no check of others.
  if (!preview.placements_pending || !f?.takes_model || !f.movable || f.pull_request) return;
  const asked = resumeModelAsk(f, resumeChoice(resumeDialog.choices, step));
  const last = resumeDialog.placing[step];
  const status = document.getElementById(`resume-placing-${step}`);
  // Another model… without its name yet: the check before it counts no more, and as the places
  // shown may be of any choice before, the next one is checked whatever it is.
  if (asked.model === "") {
    last?.request.abort();
    if (last) resumeDialog.placing[step] = { settings: null, request: last.request };
    status.textContent = said;
    return;
  }
  const settings = Object.entries(asked).map(([name, value]) => `&${name}=${encodeURIComponent(value)}`).join("");
  if ((last ? last.settings : "") === settings) return;
  last?.request.abort();
  const check = { settings, request: new AbortController() };
  resumeDialog.placing[step] = check;
  status.textContent = `Checking where step ${step} can run with this model and reasoning…`;
  let answer;
  try {
    answer = await api(`/api/runs/${encodeURIComponent(run)}/resume-preview/placements?step=${encodeURIComponent(step)}${settings}`, {
      cache: "no-store", answered: {}, signal: check.request.signal,
    });
  } catch (err) {
    answer = { refused: err.message };
  }
  if (resumeDialog.placing[step] !== check || resumeDialog.preview !== preview || !$("#resume-dialog").open) return;
  const row = Array.isArray(answer?.failed) ? answer.failed.find((r) => r?.step === step) : null;
  if (!Array.isArray(row?.places) || !row.places.every((p) => typeof p === "string")) {
    const why = answer?.refused || "The agent didn't return the placement choices.";
    status.textContent = `Couldn't check where step ${step} can run with this model and reasoning: ${why}`;
    return;
  }
  const { on } = resumeChoice(resumeDialog.choices, step);
  const dropped = on && !row.places.includes(on);
  if (dropped) resumeDialog.choices[step].on = "";
  showResumePlaces(f, row);
  status.textContent = dropped
    ? `${on} can't take step ${step} with this model and reasoning: it runs on ${f.on}, or choose another place.`
    : said || `Finished checking where step ${step} can run with this model and reasoning.`;
  if (!dropped) return;
  redrawResumeModels(step, true);
  redrawResumeKept();
  renderResumeLists();
  checkResumePlaces(step, status.textContent);
}

/** Ends the checks of places still going. */
function stopResumePlacing() {
  for (const { request } of Object.values(resumeDialog.placing)) request.abort();
  resumeDialog.placing = {};
}

/** The words of the dialog that differ in queue mode (#2961): its intro and its button. */
function resumeDialogMode(queue) {
  $("#resume-loading").hidden = queue;
  const intro = $("#resume-intro");
  resumeDialog.intro ??= intro.textContent;
  intro.textContent = queue
    ? "Proofkin resumes the run as soon as its last running step ends. The steps that finished are reused with their signed results and work; the step you choose goes on as you say here, and so do the steps after it."
    : resumeDialog.intro;
  $("#resume-submit").textContent = queue ? "Queue retry" : "Resume run";
}

/** Opens the Resume… dialog in queue mode for failed step `t` (#2961), whose run goes on, from
 * `opener` (its Try again when the run stops): the step, Run it again or Send its work back,
 * and more time for a step its timeout cancelled, sent to `choice.url` once chosen. */
function openQueuedResumeDialog(t, choice, opener) {
  prepareDialog("#resume-dialog");
  const steps = resumeQueueSteps(t, state.tasks ?? []);
  Object.assign(resumeDialog, {
    run: choice.run ?? t.retry?.run ?? t.run, preview: null, request: null, choices: {}, opener,
    queue: { url: choice.url, plan: t.plan, step: t.step, steps },
  });
  $("#resume-form").reset();
  $("#resume-h").textContent = `Try again when plan ${t.plan}'s run stops`;
  resumeDialogMode(true);
  $("#resume-error").textContent = "";
  const submit = $("#resume-submit");
  submit.removeAttribute("aria-disabled");
  submit.removeAttribute("aria-describedby");
  renderQueueSteps();
  renderResumeLists();
  $("#resume-dialog").showModal();
  $("#resume-failed select, #resume-failed input")?.focus();
}

/** Queue mode's choices (#2961): the failed step, when the run has more than one, then Run it
 * again or Send its work back with its result, where a model step before it made work, and
 * for a step its timeout cancelled, how much more time it gets, and with kept work, Start over
 * instead (#4837). */
function renderQueueSteps() {
  const { queue, choices } = resumeDialog;
  const s = queue.steps.find((x) => x.step === queue.step) ?? queue.steps[0];
  const choice = resumeQueueChoice(choices, s);
  const pick = queue.steps.length > 1 ? el("label", { class: "field" },
    el("span", { text: "Step" }),
    el("select", { id: "resume-queue-step", "aria-describedby": "resume-queue-step-hint" },
      ...queue.steps.map((x) => el("option", { value: x.step, text: x.step, selected: x.step === s.step }))),
    el("span", { class: "muted small", id: "resume-queue-step-hint", text: "The failed step that goes on when the run stops." }))
    : null;
  const timedOut = resumeQueueTimedOut(s);
  const more = timedOut ? el("label", { class: "field narrow" },
    el("span", { text: "Time" }),
    el("select", {
      id: "resume-queue-time", "aria-describedby": "resume-queue-time-hint", disabled: choice.how === "send_back",
    }, ...[[1, "The same time"], [2, "Twice the time"], [3, "Three times the time"], [4, "Four times the time"]]
      .map(([factor, text]) => el("option", { value: String(factor), text, selected: factor === Number(choice.factor) }))),
    el("span", {
      class: "muted small", id: "resume-queue-time-hint",
      text: "Its timeout cancelled it: it runs again with this much of its timeout. Only the time it runs counts.",
    }))
    : null;
  const over = resumeQueueHasKept(s) ? [
    el("label", { class: "check" },
      el("input", {
        type: "checkbox", id: "resume-queue-over", "aria-label": `Start over instead: step ${s.step}`,
        "aria-describedby": "resume-queue-over-hint", checked: Boolean(choice.over), disabled: choice.how === "send_back",
      }),
      el("span", { text: "Start over instead" })),
    el("span", {
      class: "muted small", id: "resume-queue-over-hint",
      text: "Otherwise it goes on from the work a timeout cut short, if it can.",
    }),
  ] : [];
  const legend = el("legend", { text: `Step ${s.step} ${s.status === "cancelled" ? "was cancelled" : "failed"}` });
  const name = `resume-queue-how-${s.step}`;
  const how = resumeQueueSendsBack(s) ? [
    el("label", { class: "check" },
      el("input", { type: "radio", name, value: "again", checked: choice.how !== "send_back" }),
      el("span", { text: "Run it again" })),
    more || over.length ? el("div", { class: "team-sub" }, more, ...over) : null,
    el("label", { class: "check" },
      el("input", { type: "radio", name, value: "send_back", checked: choice.how === "send_back", "aria-describedby": `${name}-hint` }),
      el("span", { text: "Send its work back with its result" })),
    el("span", {
      class: "muted small team-sub", id: `${name}-hint`,
      text: `The steps before it (${resumeAnd(s.retry.send_back)}) are done again from their earlier work, told what ${s.step} found; then ${s.step} runs again on the new work.`,
    }),
  ] : [el("p", { class: "muted small", text: "It runs again: no model step before it made work to send back." }), more, ...over];
  $("#resume-failed").replaceChildren(...[pick, el("fieldset", { class: "field resume-step" }, legend, how)].filter(Boolean));
  $("#resume-failed").hidden = false;
}

/** A queue mode choice changed (#2961): the step (its choices drawn again), how it goes on,
 * its time, or whether it starts over. */
function onQueueChoice(e) {
  const { queue, choices } = resumeDialog;
  if (e.target.id === "resume-queue-step") {
    queue.step = e.target.value;
    renderQueueSteps();
    document.getElementById("resume-queue-step")?.focus();
    return;
  }
  const s = queue.steps.find((x) => x.step === queue.step) ?? queue.steps[0];
  const choice = resumeQueueChoice(choices, s);
  if (e.target.type === "radio") choice.how = e.target.value;
  else if (e.target.id === "resume-queue-time") choice.factor = Number(e.target.value);
  else if (e.target.id === "resume-queue-over") choice.over = e.target.checked;
  else return;
  choices[s.step] = choice;
  for (const id of ["resume-queue-time", "resume-queue-over"]) {
    const field = document.getElementById(id);
    if (field) field.disabled = choice.how === "send_back";
  }
}

/** Queues the resume of the dialog's run, still going (#2961), as its choices say, with Queue
 * retry busy meanwhile: the card then says so, and the agent's refusal shows in its words. */
async function submitQueuedResume() {
  const { queue, choices } = resumeDialog;
  const s = queue.steps.find((x) => x.step === queue.step) ?? queue.steps[0];
  const body = resumeQueueAsk(s, choices);
  const button = $("#resume-submit");
  if (buttonBusy(button)) return;
  $("#resume-error").textContent = "";
  try {
    const result = await busyButton(button, "Queuing…",
      () => api(queue.url, { method: "POST", body: JSON.stringify(body) }));
    // Until the agent's next word on its steps, its card says what was queued.
    const asked = body.steps[s.step];
    const mode = asked.how === "send_back" ? "send_back" : "again";
    const factor = asked.timeout ? Number(resumeQueueChoice(choices, s).factor) || 1 : 1;
    const next = asked.timeout ? Math.min(Number(s.retry.timeout_secs) * factor, 7 * 86400) : null;
    const task = (state.tasks ?? []).find((x) => x.id === s.id);
    if (task) {
      task.retry = { ...task.retry, kind: "queued", run: resumeDialog.run, mode, time_factor: factor, next_timeout_secs: next };
    }
    renderTasks();
    // Back to the card's Cancel retry, which replaced the button that opened it.
    const key = `queued:${resumeDialog.run}`;
    resumeDialog.opener = [...document.querySelectorAll("[data-step-retry]")]
      .find((b) => b.getAttribute("data-step-retry") === key) ?? null;
    $("#resume-dialog").close();
    const what = mode === "send_back" ? `sends step ${s.step}'s work back` : `runs step ${s.step} again`;
    toast(result?.message ?? `Queued: once plan ${queue.plan}'s run stops, Proofkin resumes it and ${what}.`);
  } catch (err) {
    $("#resume-error").textContent = err.message;
  }
}

function resumePlace(f) {
  const id = `resume-place-${f.step}`;
  if (!f.places?.length) return el("p", { id, class: "muted small", text: resumeStaysText(f) });
  const defaultPlace = f.pull_request && !f.original_online
    ? "Let Proofkin choose a peer in the same repository"
    : `${f.on} (where it ran)`;
  const labelPlace = (p) => f.pull_request ? `go on from ${p.slice(1)} (same repository)` : p;
  return el("label", { id, class: "field" },
    el("span", { text: "Runs on" }),
    el("select", {
      id: `resume-on-${f.step}`, "data-step": f.step, "aria-describedby": `resume-on-${f.step}-hint`,
      disabled: resumeChoice(resumeDialog.choices, f.step).how === "send_back",
    }, el("option", { value: "", text: defaultPlace }), ...f.places.map((p) => el("option", { value: p, text: labelPlace(p) }))),
    el("span", {
      class: "muted small", id: `resume-on-${f.step}-hint`, text: f.pull_request
        ? "A peer with a folder in the same repository will follow the open pull request."
        : "Another peer or folder the plan check accepts for it, or where it ran.",
    }));
}

/** What step `s` (of resumeKeptSteps) goes on from (#4837), with its Start over instead unless it
 * starts over anyway: held until it is sent to another place, if only that (`movable`) may have
 * it go on. */
function resumeKeptFields(s, movable = false) {
  const id = `resume-over-${s.step}`;
  const choice = resumeChoice(resumeDialog.choices, s.step);
  const hint = resumeKeptHint(s, choice);
  return [
    el("p", { class: "muted small resume-kept", id: `${id}-hint`, text: hint }),
    resumeKeptIsLost(s.kept, movable) ? null : el("label", { class: "check" },
      el("input", {
        type: "checkbox", id, "data-step": s.step, "aria-label": `Start over instead: step ${s.step}`,
        "aria-describedby": `${id}-hint`, disabled: resumeKeptIsLost(s.kept, choice.on),
      }),
      el("span", { text: "Start over instead" })),
  ];
}

/** What the dialog says each step with kept work goes on from, as the choices are now, with its
 * Start over instead held while it starts over anyway, as for the work sent back. */
function redrawResumeKept() {
  const { preview, choices } = resumeDialog;
  for (const s of resumeKeptSteps(preview, choices)) {
    const hint = document.getElementById(`resume-over-${s.step}-hint`);
    if (hint) hint.textContent = resumeKeptHint(s, resumeChoice(choices, s.step));
    const over = document.getElementById(`resume-over-${s.step}`);
    if (over) over.disabled = resumeKeptIsLost(s.kept, resumeChoice(choices, s.step).on);
  }
}

/** Each failed step's choice: Run it again, on where it ran or another place the plan check
 * accepts, or Send its work back when a model step before it made work. A step its timeout
 * cancelled says how long it ran and had waited; each says what it took the last time it ran,
 * and runs again with the timeout it is given (#2535), and a step that runs a model, on the
 * model and at the effort chosen (#3830). Each step that runs again says what it goes on from
 * where it has kept work, one that didn't fail in this run too (#4837). */
function renderResumeSteps(loading = null) {
  const preview = resumeDialog.preview;
  const box = $("#resume-failed");
  const keptSteps = preview ? resumeKeptSteps(preview) : [];
  box.replaceChildren();
  if (loading) box.append(loading);
  box.append(...(preview?.failed ?? []).map((f) => {
    const name = `resume-how-${f.step}`;
    const where = loading && f.movable ? el("p", {
      id: `resume-place-${f.step}`, class: "muted small", text: `Original target: ${f.on}`,
    }) : resumePlace(f);
    const timedOut = resumeTimedOutText(f);
    const lastRun = resumeLastRunText(f);
    const why = [
      timedOut ? el("p", { class: "resume-timed-out", text: timedOut }) : null,
      lastRun ? el("p", { class: "muted small resume-last-run", text: lastRun }) : null,
    ];
    const timeout = resumeTakesTimeout(f) ? resumeTimeoutField(f) : null;
    const models = f.takes_model ? [
      ...resumeModelFields(f), el("p", { id: `resume-placing-${f.step}`, class: "muted small resume-placing", role: "status" }),
    ] : null;
    const status = f.cancelled ? "was cancelled" : "failed";
    const legend = el("legend", { text: `Step ${f.step} ${status}${f.peer ? ` on ${f.peer}` : ""}` });
    const keptStep = keptSteps.find((s) => s.step === f.step);
    const kept = keptStep ? resumeKeptFields(keptStep, f.movable) : null;
    if (!f.send_back.length) {
      return el("fieldset", { class: "field resume-step" }, legend, why,
        el("p", { class: "muted small", text: resumeOnlyAgainText(f) }), kept, where, models, timeout);
    }
    return el("fieldset", { class: "field resume-step" }, legend, why,
      el("label", { class: "check" },
        el("input", { type: "radio", name, value: "again", "data-step": f.step, checked: true }),
        el("span", { text: "Run it again" })),
      el("div", { class: "team-sub" }, kept, where, models, timeout),
      el("label", { class: "check" },
        el("input", {
          type: "radio", name, value: "send_back", "data-step": f.step, "aria-describedby": `resume-back-${f.step}-hint`,
        }),
        el("span", { text: "Send its work back with its result" })),
      el("span", { class: "muted small team-sub", id: `resume-back-${f.step}-hint`, text: resumeSendBackText(preview, f) }));
  }), ...keptSteps.filter((s) => !preview.failed.some((f) => f.step === s.step)).map((s) => {
    const ended = { skipped: "didn't run", cancelled: "was cancelled" }[s.status] ?? "didn't finish";
    return el("fieldset", { class: "field resume-step" }, el("legend", { text: `Step ${s.step} ${ended}` }), resumeKeptFields(s));
  }));
  box.hidden = !box.childElementCount;
}

/** The timeout failed step `f` runs again with (#1629, #2535), written as the plan's timeout=:
 * filled in with the one it ran with, or for a step its timeout cancelled with twice that,
 * beside the one it ran with. Empty, it keeps the one it ran with. */
function resumeTimeoutField(f) {
  const id = `resume-timeout-${f.step}`;
  const now = f.timeout_secs == null ? null : resumeTimeoutText(f.timeout_secs);
  const fill = resumeTimeoutFill(f);
  return el("label", { class: "field narrow" },
    el("span", {}, "Timeout ", el("span", { class: "muted", text: "(optional)" })),
    el("span", { class: "resume-timeout" },
      el("input", {
        type: "text", id, value: fill, "data-step": f.step, autocomplete: "off", spellcheck: "false",
        "aria-describedby": `${id}-hint`,
      }),
      now && fill !== now ? el("span", { class: "muted", text: `instead of ${now}` }) : null),
    el("span", {
      class: "muted small", id: `${id}-hint`,
      text: "Written as in the plan, such as 90m, 2h or 1d (s, m, h or d; at most 7d). Only the time it runs counts. "
        + (now ? `Leave it empty to keep ${now}.` : "Leave it empty for no timeout."),
    }));
}

/** The Model and Reasoning lists failed step `f` runs again with (#3830), and the name of
 * another model where its peer lets one be typed. */
function resumeModelFields(f) {
  const [id, named, level] = ["model", "named-model", "effort"].map((part) => `resume-${part}-${f.step}`);
  const parts = {
    model: el("select", { id, "data-step": f.step, "aria-describedby": `${id}-hint` }),
    modelHint: el("span", { class: "muted small", id: `${id}-hint` }),
    name: el("input", {
      type: "text", class: "mono", id: named, "data-step": f.step, autocomplete: "off", spellcheck: "false",
      placeholder: "e.g. claude-sonnet-5.5",
    }),
    effort: el("select", { id: level, "data-step": f.step, "aria-describedby": `${level}-hint` }),
    effortHint: el("span", { class: "muted small", id: `${level}-hint` }),
  };
  const fields = [
    el("label", { class: "field" }, el("span", { text: "Model" }), parts.model, parts.modelHint),
    el("label", { class: "field" }, el("span", { text: "Model name" }), parts.name),
    el("label", { class: "field" }, el("span", { text: "Reasoning" }), parts.effort, parts.effortHint),
  ];
  drawResumeModels(f, parts, true);
  return fields;
}

/** Draws failed step `f`'s Reasoning list again as its choice is now, and its Model list with
 * `models` set (its place changed), keeping in its choice only what is still offered. */
function drawResumeModels(f, parts, models) {
  const choice = resumeChoice(resumeDialog.choices, f.step);
  const pick = resumeModelPick(f, choice);
  const back = choice.how === "send_back" && f.send_back.length > 0;
  const place = choice.on || f.on;
  if (models) {
    parts.model.replaceChildren(...modelOptionNodes(pick.models));
    parts.model.value = pick.model;
    parts.modelHint.textContent = !pick.named ? `${place} lists no models now: keep it as it ran, or name another.`
      : pick.other ? `The models ${place} offers, or another one by name.` : `The models ${place} offers.`;
  }
  parts.name.closest("label").hidden = pick.model !== OTHER_MODEL;
  parts.effort.replaceChildren(...modelOptionNodes(pick.efforts));
  parts.effort.value = pick.effort;
  parts.effortHint.textContent = pick.fixed ? "This model takes no reasoning level."
    : "How hard the model reasons, from the levels it supports and its peer allows.";
  parts.model.disabled = back;
  parts.name.disabled = back;
  parts.effort.disabled = back || pick.fixed;
  if (choice.model || choice.effort) {
    resumeDialog.choices[f.step] = { ...choice, model: pick.model, effort: pick.effort };
  }
}

/** drawResumeModels for step `step`'s lists on the page, if it has them. */
function redrawResumeModels(step, models) {
  const f = resumeDialog.preview.failed.find((x) => x.step === step);
  if (!f?.takes_model) return;
  const part = (name) => document.getElementById(`resume-${name}-${step}`);
  drawResumeModels(f, {
    model: part("model"), modelHint: document.getElementById(`resume-model-${step}-hint`), name: part("named-model"),
    effort: part("effort"), effortHint: document.getElementById(`resume-effort-${step}-hint`),
  }, models);
}

/** The steps reused and those that run, as the choices are now, and the note while some
 * step sends its work back. */
function renderResumeLists() {
  const { preview, choices } = resumeDialog;
  const box = $("#resume-lists");
  box.hidden = !preview;
  $("#resume-intro").hidden = !preview && !resumeDialog.queue;
  $("#resume-note-field").hidden = !preview || !resumeSendsBack(preview, choices);
  if (!preview) {
    box.replaceChildren();
    return;
  }
  const lists = resumeLists(preview, choices);
  box.replaceChildren(
    el("section", { class: "resume-part", "aria-labelledby": "resume-reused-h" },
      el("h3", { id: "resume-reused-h", text: `Reused (${lists.reused.length})` }),
      lists.reused.length
        ? el("ul", { class: "resume-list" }, ...lists.reused.map((s) => el("li", {}, el("span", { class: "mono", text: s }))))
        : el("p", { class: "muted small", text: "None: every step runs." })),
    el("section", { class: "resume-part", "aria-labelledby": "resume-runs-h" },
      el("h3", { id: "resume-runs-h", text: `Runs (${lists.runs.length})` }),
      el("ul", { class: "resume-list" }, ...lists.runs.map((r) => el("li", {},
        el("span", { class: "mono", text: r.step }), el("span", { class: "muted", text: ` · ${r.why}` }))))));
}

/** A failed step's choice changed: its place, model, effort and new timeout are picked only
 * while it runs again, and the lists follow. Another place offers its own models, and another
 * model or effort, once its name is typed, its own places. */
function onResumeChoice(e) {
  if (resumeDialog.queue) return onQueueChoice(e);
  const step = e.target.dataset.step;
  if (!step || !resumeDialog.preview) return;
  if (e.target.id === `resume-named-model-${step}`) {
    checkResumePlaces(step);
    return;
  }
  if (e.target.id === `resume-over-${step}`) {
    resumeDialog.choices[step] = { ...resumeChoice(resumeDialog.choices, step), over: e.target.checked };
    redrawResumeKept();
    return;
  }
  const choice = resumeChoice(resumeDialog.choices, step);
  const setting = ["on", "model", "effort"].find((name) => e.target.id === `resume-${name}-${step}`);
  if (e.target.type === "radio") choice.how = e.target.value;
  else if (setting) choice[setting] = e.target.value;
  else return;
  resumeDialog.choices[step] = choice;
  if (setting !== "effort") redrawResumeModels(step, setting === "on");
  redrawResumeKept();
  if (setting === "model" && e.target.value === OTHER_MODEL) document.getElementById(`resume-named-model-${step}`).focus();
  for (const id of [`resume-on-${step}`, `resume-timeout-${step}`]) {
    const field = document.getElementById(id);
    if (field) field.disabled = choice.how === "send_back";
  }
  renderResumeLists();
  if (setting) checkResumePlaces(step);
}

/** A failed step's timeout (#1629, #2535) or model's name (#3830), as it is typed. The reused
 * and running steps don't change with it. */
function onResumeTyped(e) {
  const step = e.target.dataset.step;
  if (!step || !resumeDialog.preview) return;
  const setting = { [`resume-timeout-${step}`]: "timeout", [`resume-named-model-${step}`]: "name" }[e.target.id];
  if (!setting) return;
  resumeDialog.choices[step] = { ...resumeChoice(resumeDialog.choices, step), [setting]: e.target.value };
  if (setting === "name") redrawResumeModels(step, false);
}

/** Starts the run that resumes the dialog's run, as the choices and the note say, with Resume
 * run busy (#2670) and the fields held meanwhile: the start already has what they say. */
async function submitResume(e) {
  e.preventDefault();
  if (resumeDialog.queue) return submitQueuedResume();
  const { run, preview, choices, request } = resumeDialog;
  if (!preview) return;
  const body = resumeAsk(preview, choices, $("#resume-note").value);
  const lists = resumeLists(preview, choices);
  const button = $("#resume-submit");
  if (buttonBusy(button)) return;
  $("#resume-error").textContent = "";
  // A disabled field loses the focus: the busy button has it until the start ends.
  const field = document.activeElement?.closest("#resume-failed") ? document.activeElement : null;
  if (field) button.focus();
  holdResumeFields(true);
  try {
    const started = await busyButton(button, "Resuming…",
      () => api(`/api/runs/${encodeURIComponent(run)}/resume`, { method: "POST", body: JSON.stringify(body) }));
    // The new run shows under Tasks, and the button that opened this goes away.
    if (resumeDialog.request === request) {
      resumeDialog.opener = null;
      $("#resume-dialog").close();
      if ($("#run-dialog").open) $("#run-dialog").close();
    }
    const earlier = state.runs.find((r) => r.id === run)?.plan;
    const plans = `${earlier != null ? ` (plan ${earlier})` : ""} in plan ${started.plan}`;
    toast(`Resuming run ${run}${plans}: ${resumeCount(lists.reused.length)} reused, ${lists.runs.length} to run. Follow it under Tasks.`);
  } catch (err) {
    if (resumeDialog.request !== request) return;
    // A placement refusal during the POST invalidated this preview. busyButton just
    // restored the old enabled state; keep the refusal and don't offer another start.
    if (!resumeDialog.preview) {
      button.setAttribute("aria-disabled", "true");
      return;
    }
    holdResumeFields(false);
    if (document.activeElement === button) field?.focus();
    $("#resume-error").textContent = err.message;
  }
}

function initResumeDialog() {
  const dialog = $("#resume-dialog");
  $("#resume-cancel").addEventListener("click", () => dialog.close());
  $("#resume-form").addEventListener("submit", submitResume);
  $("#resume-failed").addEventListener("change", onResumeChoice);
  $("#resume-failed").addEventListener("input", onResumeTyped);
  // Back to the button that opened it: rebuilt by then (found by its label), or the tasks.
  dialog.addEventListener("close", () => {
    if (dialog.open) return;
    resumeDialog.request?.abort();
    resumeDialog.request = null;
    stopResumePlacing();
    const opener = resumeDialog.opener;
    const label = opener?.getAttribute("aria-label");
    const shown = (b) => b?.isConnected && !b.closest("dialog:not([open])");
    const back = shown(opener) ? opener
      : label ? [...document.querySelectorAll("#task-list button[aria-label]")].find((b) => b.getAttribute("aria-label") === label) : null;
    (back ?? $("#tasks-h")).focus({ preventScroll: Boolean(back) });
  });
}
