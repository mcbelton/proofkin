// Proofkin web UI: a plan run and the runs that resume it, as one family in Tasks. A run's
// resumes show inside its card as its children (a second resume under the first), the outer
// card sums up the family's newest run, a failed step an earlier run left shows resumed, and
// only the newest run offers Resume…: an earlier one links to the run that resumed it ("Resumed
// in plan N"). A stopped run the boss will resume by itself says when, with Resume now. A plan
// that builds on a run's work (base=RUN:STEP, or Build on it…) is linked both ways: the run's
// card says "Continued in plan N", the plan's "Builds on plan M's run" (#2534). What
// the page reads comes from GET /api/state and /api/runs (`run_links`, `auto_resumes`,
// `run_superseded`, each step's `shape.base`): nothing is inferred. A stopped run whose work
// goes on in another plan leads its card with that plan, and a failed one a later plan
// superseded says it is no longer needed, its Resume… asking first (#2785). The pure helpers at the top
// are tested in node (tests/plan_family.test.cjs, tests/plan_builds_on.test.cjs,
// tests/plan_goes_on.test.cjs); the
// rest uses app.js and resume.js helpers (el, api, toast, stamp, state, renderTasks, openRun,
// resumeButton, confirmDialog) when it runs.
"use strict";

const planFamilyGoing = (s) => s.status === "running" || s.status === "waiting";

/** The plans in `tasks` (a plan's steps share its `plan` id), each linked to the run it
 * resumes and the runs that resume it, by id: { id, steps, run, resumes, parent, children,
 * root, automatic }. `parent` is the plan whose run it resumes, when that plan is listed;
 * `root` the first run of its family; `automatic` ({ try_number, tries }) when the boss
 * resumed it by itself, as `links` (`run_links`) say, else null; `how` is "automatic",
 * "manual" or, for a resume `links` don't name yet, null. Asked again of the same tasks and links
 * (the same objects, in the same order), it answers the families it found before, which their
 * callers only read: Tasks asks several times a draw (#3184). */
function planFamilies(tasks, links = []) {
  const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
  planFamilies.last ??= [];
  const found = planFamilies.last.find((m) => same(m.tasks, tasks) && same(m.links, links));
  if (found) return found.plans;
  const near = planFamilies.last.find((m) => m.tasks.length === tasks.length && same(m.links, links));
  const plans = (near && planFamiliesPatched(near, tasks)) ?? planFamiliesOf(tasks, links);
  // Tasks asks with and without the links: one of each is kept.
  planFamilies.last = [{ tasks: [...tasks], links: [...links], plans }, ...planFamilies.last].slice(0, 2);
  return plans;
}

/** The families of `tasks` from those found before (`was`: { tasks, plans }) of as many tasks,
 * some of them changed in place, as a live update changes a step's progress (#3184): each
 * changed one still the same task, of the same plan, with the same run, the same run it
 * resumes and the same run it builds on, so the families link as they did. Only the plans of
 * the changed steps are new; null when a step changed more than that. */
function planFamiliesPatched(was, tasks) {
  const swapped = new Map();
  const changed = new Set();
  for (let i = 0; i < tasks.length; i += 1) {
    const a = was.tasks[i];
    const b = tasks[i];
    if (a === b) continue;
    if (a.id !== b.id || a.plan !== b.plan || a.run !== b.run || a.resumes !== b.resumes || planBaseRun(a) !== planBaseRun(b)) {
      return null;
    }
    swapped.set(a, b);
    if (b.plan != null) changed.add(b.plan);
  }
  if (!changed.size) return was.plans;
  const plans = new Map(was.plans);
  for (const id of changed) {
    const p = plans.get(id);
    plans.set(id, { ...p, steps: p.steps.map((s) => swapped.get(s) ?? s) });
  }
  // The families are the plans they were.
  const byRoot = planFamilyMembers.byPlans?.get(was.plans);
  if (byRoot) planFamilyMembers.byPlans.set(plans, byRoot);
  return plans;
}

/** The families planFamilies finds, worked out. */
function planFamiliesOf(tasks, links) {
  const plans = new Map();
  for (const t of tasks) {
    if (t.plan == null) continue;
    if (!plans.has(t.plan)) plans.set(t.plan, { id: t.plan, steps: [] });
    plans.get(t.plan).steps.push(t);
  }
  const byRun = new Map();
  for (const p of plans.values()) {
    p.run = p.steps.find((s) => s.run)?.run ?? null;
    p.resumes = p.steps.find((s) => s.resumes)?.resumes ?? null;
    p.children = [];
    if (p.run) byRun.set(p.run, p.id);
  }
  for (const p of plans.values()) {
    const parent = p.resumes ? byRun.get(p.resumes) : undefined;
    p.parent = parent != null && parent !== p.id ? parent : null;
    // A run still going has no saved id on its steps yet: its link names the run it resumes.
    const link = p.resumes
      ? links.find((l) => (p.run ? l.id === p.run : l.resumes === p.resumes)) ?? null : null;
    p.automatic = link?.automatic ?? null;
    p.how = link ? (link.automatic ? "automatic" : "manual") : null;
  }
  for (const p of plans.values()) {
    const seen = new Set([p.id]);
    let root = p;
    while (root.parent != null && !seen.has(root.parent)) {
      seen.add(root.parent);
      root = plans.get(root.parent);
    }
    // Runs can't resume each other in a ring; should the links say so, this one starts it.
    if (root.parent != null) {
      p.parent = null;
      root = p;
    }
    p.root = root.id;
  }
  for (const p of plans.values()) if (p.parent != null) plans.get(p.parent).children.push(p.id);
  for (const p of plans.values()) p.children.sort((a, b) => a - b);
  planFamilyBuilds(plans, byRun);
  return plans;
}

/** The evidence run whose work step `s` starts from (`base=RUN:STEP`, as Build on it…
 * writes it), or null. */
function planBaseRun(s) {
  const base = s.shape?.base;
  const at = typeof base === "string" ? base.indexOf(":") : -1;
  return at > 0 ? base.slice(0, at) : null;
}

/** Links each plan in `plans` with the runs whose work it builds on (`buildsOn`: { run, plan },
 * `plan` the listed plan that ran it, else null) and each plan with those that build on its
 * run (`continuedIn`, plan ids). A resume of a plan that builds on the same run goes on from
 * that plan: only the first is named, and a plan never continues its own family (#2534). */
function planFamilyBuilds(plans, byRun) {
  const runs = new Map([...plans.values()].map((p) => [p.id, new Set(p.steps.map(planBaseRun).filter(Boolean))]));
  for (const p of plans.values()) {
    const parentRuns = p.parent != null ? runs.get(p.parent) : new Set();
    p.buildsOn = [...runs.get(p.id)].filter((run) => !parentRuns.has(run)).map((run) => {
      const plan = byRun.get(run);
      return { run, plan: plan != null && plans.get(plan).root !== p.root ? plan : null };
    });
    p.continuedIn = [];
  }
  for (const p of plans.values()) {
    for (const b of p.buildsOn) if (b.plan != null) plans.get(b.plan).continuedIn.push(p.id);
  }
  for (const p of plans.values()) p.continuedIn.sort((a, b) => a - b);
}

/** Where plan `p`'s run goes on in plans that build on its work, on its title line:
 * { plan, run: null, text, going }, text "Continued in plan 91 · running" (its family's newest
 * run: running, done or stopped). */
function planFamilyContinued(p, plans) {
  return (p.continuedIn ?? []).map((id) => {
    const newest = planFamilyNewest(plans, plans.get(id).root);
    const going = newest.steps.some(planFamilyGoing);
    const word = going ? "running" : newest.steps.every((s) => s.status === "done") ? "done" : "stopped";
    return { plan: id, run: null, text: `Continued in plan ${id} · ${word}`, going };
  });
}

/** What plan `p`'s card says of the runs whose work it builds on: "Builds on plan 70's run"
 * (a link to its card), or "Builds on run R" when that plan isn't listed (to the run). */
function planFamilyBuildsOn(p) {
  return (p.buildsOn ?? []).map((b) => (b.plan != null
    ? { plan: b.plan, run: null, text: `Builds on plan ${b.plan}'s run` }
    : { plan: null, run: b.run, text: `Builds on run ${b.run}` }));
}

/** A plan still going (running or waiting) in `tasks` that builds on run `runId`'s work, or
 * null: resuming the run, or trying its step again, would do that work a second time. */
function planContinuedBy(tasks, runId) {
  if (!runId) return null;
  const going = new Set(tasks.filter((t) => t.plan != null && planFamilyGoing(t)).map((t) => t.plan));
  return tasks.find((t) => going.has(t.plan) && planBaseRun(t) === runId)?.plan ?? null;
}

/** Asks before resuming run `runId` while plan `plan` builds on its work (see planContinuedBy):
 * true to go on. It names the run, what is done again and what stays (#2672). */
function planContinuedConfirm(plan, runId) {
  return confirmDialog({
    title: `Resume run ${runId}?`,
    body: `Plan ${plan} is running from run ${runId}'s work. Resuming run ${runId} does that work again in another run, which may open and merge pull requests of its own. Plan ${plan} and what it has done stay as they are.`,
    confirm: `Resume run ${runId}`,
    irreversible: true,
  });
}

/** The plans of the family `root` starts, by id, oldest first. Each family's are found once for
 * `plans` (planFamilies'), as Tasks asks for them for every card it draws (#3184). */
function planFamilyMembers(plans, root) {
  return [...planFamilyIds(plans, root)];
}

/** planFamilyMembers' list itself, not a copy, for its callers that only read it: Tasks reads
 * it of every family each draw (#3184). */
function planFamilyIds(plans, root) {
  planFamilyMembers.byPlans ??= new WeakMap();
  let byRoot = planFamilyMembers.byPlans.get(plans);
  if (!byRoot) {
    byRoot = new Map();
    for (const p of plans.values()) {
      if (!byRoot.has(p.root)) byRoot.set(p.root, []);
      byRoot.get(p.root).push(p.id);
    }
    for (const ids of byRoot.values()) ids.sort((a, b) => a - b);
    planFamilyMembers.byPlans.set(plans, byRoot);
  }
  return byRoot.get(root) ?? [];
}

/** The family's newest run: the one that goes on from all the others. */
function planFamilyNewest(plans, root) {
  return plans.get(planFamilyIds(plans, root).at(-1));
}

/** A resume's title in its parent's card: how it started, its plan and the plan it resumes. */
function planFamilyTitle(p) {
  const plans = `plan ${p.id}${p.parent != null ? ` · resumes plan ${p.parent}` : ""}`;
  if (p.how === "automatic") {
    return `Resumed automatically · try ${p.automatic.try_number} of ${p.automatic.tries} · ${plans}`;
  }
  return p.how === "manual" ? `Resumed manually · ${plans}` : `Resumed · ${plans}`;
}

/** Step `s` of plan `p` as its card shows it: "resumed" when it failed or was cancelled and
 * a later run of the family took it up, else as `statusOf` says. */
function planFamilyStatus(s, p, statusOf = (t) => t.status) {
  return p?.children.length && (s.status === "failed" || s.status === "cancelled") ? "resumed" : statusOf(s);
}

/** What the outer card of the family `root` starts says: its newest run's state, worst first,
 * as "ship running · 3 of 4 steps done in plan 71" (steps named, up to 3 a status; statuses
 * from the one set, ui/app/12-status.js). */
function planFamilySummary(plans, root, statusOf = (t) => t.status) {
  const newest = planFamilyNewest(plans, root);
  const steps = newest.steps;
  const status = (s) => planFamilyStatus(s, newest, statusOf);
  const named = (state) => steps.filter((s) => status(s) === state).map((s) => s.step);
  const parts = [];
  for (const { key } of statusSet()) {
    const names = key === "done" ? [] : named(key);
    const counted = names.length ? statusCounted(key, names.length) : "";
    if (names.length) parts.push(names.length > 3 ? counted : `${resumeAnd(names)} ${counted.replace(/^\d+ /, "")}`);
  }
  parts.push(`${named("done").length} of ${steps.length} step${steps.length === 1 ? "" : "s"} done`);
  return `${parts.join(" · ")} in plan ${newest.id}`;
}

/** What plan `p`'s card offers to resume its run, with `offer` what resumeOffer says of it,
 * `pending` the automatic resumes the boss still means to make (`auto_resumes`) and
 * `autoOn` whether the owner leaves them to it: `resumedIn`, where a later run resumed it
 * ({ plan, run, text }: "Resumed in plan 71", running or done, or in a run not listed here),
 * else null; `offer`, whether Resume… can do something (never on a run resumed already);
 * `pending`, its pending automatic resume, if any; `autoOff`, whether the card says
 * automatic resumes are turned off. */
function planFamilyResume(p, plans, offer, pending = [], autoOn = true) {
  const steps = p.steps;
  const stopped = Boolean(offer.runId) && !steps.some(planFamilyGoing)
    && steps.some((s) => ["failed", "cancelled", "skipped"].includes(s.status));
  const childId = p.children?.at(-1);
  const child = childId != null ? plans?.get(childId) : null;
  let resumedIn = null;
  if (child) resumedIn = { plan: child.id, run: child.run ?? null, text: `Resumed in plan ${child.id}` };
  else if (offer.going) resumedIn = { plan: null, run: null, text: "Resumed in a new run" };
  else if (offer.resumedBy) resumedIn = { plan: null, run: offer.resumedBy, text: `Resumed in run ${offer.resumedBy}` };
  if (!stopped || resumedIn) return { resumedIn: stopped ? resumedIn : null, offer: false, pending: null, autoOff: false };
  const waiting = pending.find((a) => a.run === offer.runId) ?? null;
  return { resumedIn: null, offer: Boolean(offer.offer), pending: waiting, autoOff: Boolean(offer.offer) && !waiting && autoOn === false };
}

/** What a stopped card says of its pending automatic resume. */
function planFamilyPendingText(pending) {
  return `Resumes automatically at ${stamp(pending.due_unix * 1000)} (try ${pending.try_number} of ${pending.tries}): ${pending.reason}`;
}

/** Where stopped plan `p`'s work goes on (#2785), what its card leads with rather than how it
 * stopped: { plan, run, text, more, pulls, issues, unneeded }, else null. In the run that
 * resumed it ("Its work goes on in plan 71", see planFamilyResume, with `offer` what
 * resumeOffer says of it, and `more` the step running there and where: "ship runs there on
 * worker", `pulls` its steps' other pull requests), else in a plan that builds on its work (base=, see planFamilyBuilds; one running
 * now, else the newest), else in the
 * plan that finished its issues and superseded its run, as the tracker finds it
 * (`superseded`, GET /api/state's `run_superseded`): "Its work was done in plan 74", with the
 * pull requests it merged, or, for a run with a failed step, `unneeded` with the issues of
 * that work it finished and the `others` other plans did ("No longer needed: #2698 fixed by
 * plan 74; #2699 by another plan", see planGoesOnLine). When later plans finished only some of
 * its issues (#2975), `partial`, with those `issues`, `others` and the ones `left` ("#10
 * finished by plan 74; still to do: #20"). `plan` is set only for a plan listed in `plans`,
 * else `run` names the run to open. */
function planGoesOn(p, plans, offer, superseded = []) {
  const steps = p.steps;
  const stopped = !steps.some(planFamilyGoing) && steps.some((s) => ["failed", "cancelled", "skipped"].includes(s.status));
  if (!stopped) return null;
  const resumed = planFamilyResume(p, plans, offer).resumedIn;
  if (resumed) {
    const where = resumed.plan != null ? `plan ${resumed.plan}` : resumed.run != null ? `run ${resumed.run}` : "a new run";
    const resumedSteps = plans?.get(resumed.plan)?.steps ?? [];
    const active = resumedSteps.filter((s) => s.status === "running");
    const running = active.find(planStepPull) ?? active[0];
    const peer = running && peerShown(running.peer ?? running.target);
    const more = running ? `${running.step}${planStepPullLabel(running)} runs there${peer ? ` on ${peer}` : ""}` : null;
    const shown = running && planStepPull(running)?.url;
    const others = resumedSteps.map(planStepPull).filter((pull) => pull && pull.url !== shown);
    const pulls = [...new Map(others.map((pull) => [pull.url, pull])).values()];
    return { plan: resumed.plan, run: resumed.run, text: `Its work goes on in ${where}`, more, pulls };
  }
  const later = p.continuedIn ?? [];
  const continued = later.find((id) => plans?.get(id) && planFamilyNewest(plans, plans.get(id).root).steps.some(planFamilyGoing))
    ?? later.at(-1);
  if (continued != null) return { plan: continued, run: null, text: `Its work goes on in plan ${continued}`, pulls: [] };
  const runId = p.run ?? offer.runId;
  const found = runId ? superseded.find((x) => x.id === runId) : null;
  const by = found?.by;
  if (!by) return null;
  const listed = by.plan != null && Boolean(plans?.has(by.plan));
  const where = by.plan != null ? `plan ${by.plan}` : `run ${by.run}`;
  const left = found.left ?? [];
  const partial = left.length > 0;
  const unneeded = !partial && steps.some((s) => s.status === "failed");
  return {
    plan: listed ? by.plan : null, run: listed ? null : by.run,
    text: unneeded || partial ? where : `Its work was done in ${where}`, pulls: by.pulls ?? [],
    issues: found.issues ?? [], others: found.others ?? [], left, unneeded, partial,
  };
}

/** The later plan that superseded run `runId` by finishing every issue it worked on, and those
 * issues (GET /api/state's `run_superseded` with nothing `left`, #2785, #2975), or null. */
function planSupersededBy(runId) {
  return (state.runSuperseded ?? []).find((x) => x.id === runId && !x.left?.length) ?? null;
}

/** Asks before resuming run `runId`, which a later plan superseded (`found`, see
 * planSupersededBy): true to go on. It names the plan that did the work, with the issues other
 * plans finished, and what resuming would do again (#2785). */
function planSupersededConfirm(found, runId) {
  const by = found.by;
  const where = by.plan != null ? `Plan ${by.plan}` : `Run ${by.run}`;
  const issues = (found.issues ?? []).map((i) => `#${i.number}`);
  const pulls = (by.pulls ?? []).map((pull) => `#${pull.number}`);
  const on = issues.length ? ` on ${resumeAnd(issues)}` : "";
  const merged = pulls.length ? `, merging ${pulls.length === 1 ? "pull request" : "pull requests"} ${resumeAnd(pulls)}` : "";
  const others = (found.others ?? []).map((i) => `#${i.number}`);
  const also = others.length ? `, and ${others.length === 1 ? "another plan" : "other plans"} on ${resumeAnd(others)}` : "";
  return confirmDialog({
    title: `Resume run ${runId}?`,
    body: `It is no longer needed: ${where} did its work${on}${merged}${also}. Resuming run ${runId} does that work again in another run, which may open and merge pull requests of its own.`,
    confirm: `Resume run ${runId}`,
    irreversible: true,
  });
}

/** How a plan whose work goes on elsewhere stopped, as history under where it goes on (#2785),
 * from its cancelled step `s` ("Cancelled by you." or "Cancelled by you: why"): "Earlier, ship
 * was cancelled by you at 11:08 PM." */
function planStopHistory(s) {
  const at = s.finished_ms ? ` at ${stamp(s.finished_ms)}` : "";
  const why = s.reason ?? s.output ?? "";
  const m = /^Cancelled by ([^:]+?)(?:\.|: ([\s\S]*))$/.exec(why);
  if (!m) return `Earlier, ${s.step} stopped${at}: ${why}`;
  return `Earlier, ${s.step} was cancelled by ${m[1]}${at}${m[2] ? `: ${m[2]}` : "."}`;
}

// ---------- Resume… on the card, and Resume now ----------
/** The runs a Resume now request is starting, and the last refusal of each, by run id. */
const planResumeNowBusy = new Set();
const planResumeNowErrors = new Map();

/** Resume now: starts the pending automatic resume of run `runId` (plan `planId`) now, as a
 * manual resume that takes it over. One request at a time: the server refuses a second. */
async function planResumeNow(runId, planId) {
  if (planResumeNowBusy.has(runId)) return;
  // Drawn again, busy (#2670): the button keeps the focus it had.
  const focused = document.activeElement?.id === `resume-now-${planId}`;
  planResumeNowBusy.add(runId);
  planResumeNowErrors.delete(runId);
  renderTasks();
  if (focused) document.getElementById(`resume-now-${planId}`)?.focus();
  let started = null;
  try {
    started = await api(`/api/runs/${encodeURIComponent(runId)}/resume`, { method: "POST", body: JSON.stringify({}) });
    toast(`Resuming run ${runId} now in plan ${started.plan}. It shows in this plan's card.`);
  } catch (err) {
    planResumeNowErrors.set(runId, err.message);
  } finally {
    planResumeNowBusy.delete(runId);
    renderTasks();
    // The button is gone once the resume starts: focus goes to the new run's card, else
    // back to the button, or its card.
    const target = (started && document.getElementById(`plan-${started.plan}`))
      || document.getElementById(`resume-now-${planId}`)
      || document.getElementById(`plan-${planId}`);
    target?.focus();
  }
}

/** Where a run that a later run resumed goes on (`r`, planFamilyResume's `resumedIn`), on its
 * title line: "Resumed in plan 71", a link to that plan's card, or to the run when its plan
 * isn't listed; "Resumed in a new run" while that run has no plan here yet. */
function planResumedLink(r) {
  if (r.plan == null && r.run == null) return el("span", { class: "muted small", text: r.text });
  return el("a", {
    class: "small", href: r.plan != null ? `#plan-${r.plan}` : `#run-${r.run}`,
    onclick: (event) => {
      event.preventDefault();
      if (r.plan == null) openRun(r.run);
      else taskGroupsReveal(`plan:${r.plan}`, r.run != null ? () => openRun(r.run) : null);
    },
  }, r.text);
}

/** The line a stopped card leads with when its work goes on elsewhere (`g`, see planGoesOn):
 * "Its work goes on in plan 71 · ship (#4170) runs there on worker", a link to where, with the pull
 * requests that did the work; for a failed run no longer needed, "No longer needed: #2698
 * fixed by plan 74 (#2707)"; for a run later plans finished only some issues of, "#10
 * finished by plan 74 (#2707); still to do: #20". The issues other plans than the one named
 * finished follow it: "; #15 by another plan". */
function planGoesOnLine(g) {
  const refs = (items, what) => (items ?? []).flatMap((x, i) => [i ? ", " : null,
    externalLink(x.url, `#${x.number}`, `${what} #${x.number}, on GitHub`)]);
  const others = g.others?.length
    ? ["; ", ...refs(g.others, "Issue"), g.others.length === 1 ? " by another plan" : " by other plans"]
    : [];
  if (g.partial) {
    const pulls = g.pulls?.length ? [" (", ...refs(g.pulls, "Pull request"), ")"] : [];
    return el("p", { class: "task-meta plan-goes-on" }, ...refs(g.issues, "Issue"), " finished by ",
      planResumedLink(g), ...pulls, ...others, "; still to do: ", ...refs(g.left, "Issue"));
  }
  if (g.unneeded) {
    const issues = g.issues?.length ? [...refs(g.issues, "Issue"), " fixed by "] : ["its work was done in "];
    const pulls = g.pulls?.length ? [" (", ...refs(g.pulls, "Pull request"), ")"] : [];
    return el("p", { class: "task-meta plan-goes-on" }, "No longer needed: ", ...issues, planResumedLink(g), ...pulls,
      ...others);
  }
  const pulls = g.pulls?.length ? [" · pull request ", ...refs(g.pulls, "Pull request")] : [];
  return el("p", { class: "task-meta plan-goes-on" }, planResumedLink(g), g.more ? wholeWords(` · ${g.more}`) : null, ...pulls);
}

/** Plan `p`'s Resume… controls (`plans`, its family; `offer`, what resumeOffer says of it),
 * as planFamilyResume says with the pending automatic resumes and the owner's setting:
 * `actions` for its title line, with where its run goes on in plans that build on its work
 * ("Continued in plan N · running"); `line`, what it says of resuming below it, or null; and
 * `basis`, the line naming the runs whose work it builds on, or null (#2534). Resume… asks
 * first while a plan that builds on the run's work goes on. */
function planResumeParts(p, plans, offer) {
  // Whether automatic resumes are on is read as a stopped plan's card first asks (#3182).
  if (offer.offer && typeof settingWanted === "function") {
    settingWanted("plans", loadPlanSettings, autoResumeEnabled);
  }
  const st = planFamilyResume(p, plans, offer, state.autoResumes ?? [], autoResumeEnabled);
  const [planId, runId] = [p.id, offer.runId];
  const actions = [];
  if (st.resumedIn) actions.push(planResumedLink(st.resumedIn));
  else if (st.offer) actions.push(resumeButton(runId, planContinuedBy(state.tasks ?? [], runId)));
  actions.push(...planFamilyContinued(p, plans).map(planResumedLink));
  const builds = planFamilyBuildsOn(p);
  const basis = builds.length
    ? el("p", { class: "task-meta plan-builds-on" }, ...builds.flatMap((b, i) => [i ? " · " : null, planResumedLink(b)]))
    : null;
  let line = null;
  if (st.pending) {
    const busy = planResumeNowBusy.has(runId);
    line = el("div", { class: "plan-auto" },
      el("p", { class: "task-meta", id: `resume-auto-${planId}`, text: planFamilyPendingText(st.pending) }),
      el("button", {
        type: "button", class: "btn small", id: `resume-now-${planId}`, ...drawnBusy(busy),
        "aria-describedby": `resume-auto-${planId}`,
        title: "Start the automatic resume now, rather than wait for it",
        onclick: () => planResumeNow(runId, planId),
      }, busy ? "Resuming…" : "Resume now"),
      el("p", { class: "form-error", role: "alert", text: planResumeNowErrors.get(runId) }));
  } else if (st.autoOff) {
    line = el("p", {
      class: "task-meta",
      text: "Automatic resumes are turned off (see Plans): Resume… is how this run goes on.",
    });
  }
  return { actions, line, basis };
}
