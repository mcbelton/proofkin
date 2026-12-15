// Proofkin web UI: a plan run and the runs that resume it, as one family in Tasks. A run's
// resumes show inside its card as its children (a second resume under the first), the outer
// card sums up the family's newest run, a failed step an earlier run left shows resumed, and
// only the newest run offers Resume…: an earlier one links to the run that resumed it ("Resumed
// in plan N"). A stopped run the boss will resume by itself says when, with Resume now. A plan
// that builds on a run's work (base=RUN:STEP, or Build on it…) is linked both ways: the run's
// card says "Continued in plan N", the plan's "Builds on plan M's run" (#2534). What
// the page reads comes from GET /api/state and /api/runs (`run_links`, `auto_resumes`, each
// step's `shape.base`): nothing is inferred. The pure helpers at the top are tested in node
// (tests/plan_family.test.cjs, tests/plan_builds_on.test.cjs); the
// rest uses app.js and resume.js helpers (el, api, toast, stamp, state, renderTasks, openRun,
// resumeButton, confirmDialog) when it runs.
"use strict";

const planFamilyGoing = (s) => s.status === "running" || s.status === "waiting";

/** The plans in `tasks` (a plan's steps share its `plan` id), each linked to the run it
 * resumes and the runs that resume it, by id: { id, steps, run, resumes, parent, children,
 * root, automatic }. `parent` is the plan whose run it resumes, when that plan is listed;
 * `root` the first run of its family; `automatic` ({ try_number, tries }) when the boss
 * resumed it by itself, as `links` (`run_links`) say, else null; `how` is "automatic",
 * "manual" or, for a resume `links` don't name yet, null. */
function planFamilies(tasks, links = []) {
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

/** The plans of the family `root` starts, by id, oldest first. */
function planFamilyMembers(plans, root) {
  return [...plans.values()].filter((p) => p.root === root).map((p) => p.id).sort((a, b) => a - b);
}

/** The family's newest run: the one that goes on from all the others. */
function planFamilyNewest(plans, root) {
  return plans.get(planFamilyMembers(plans, root).at(-1));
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

/** What the outer card of the family `root` starts says: its newest run's state, as
 * "3 of 4 steps done · ship running in plan 71" (steps named, up to 3 a state). */
function planFamilySummary(plans, root, statusOf = (t) => t.status) {
  const newest = planFamilyNewest(plans, root);
  const steps = newest.steps;
  const status = (s) => planFamilyStatus(s, newest, statusOf);
  const named = (state) => steps.filter((s) => status(s) === state).map((s) => s.step);
  const parts = [`${named("done").length} of ${steps.length} step${steps.length === 1 ? "" : "s"} done`];
  for (const state of ["running", "waiting", "failed", "cancelled", "skipped"]) {
    const names = named(state);
    if (names.length) parts.push(names.length > 3 ? `${names.length} ${state}` : `${resumeAnd(names)} ${state}`);
  }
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

/** Plan `p`'s Resume… controls (`plans`, its family; `offer`, what resumeOffer says of it),
 * as planFamilyResume says with the pending automatic resumes and the owner's setting:
 * `actions` for its title line, with where its run goes on in plans that build on its work
 * ("Continued in plan N · running"); `line`, what it says of resuming below it, or null; and
 * `basis`, the line naming the runs whose work it builds on, or null (#2534). Resume… asks
 * first while a plan that builds on the run's work goes on. */
function planResumeParts(p, plans, offer) {
  const st = planFamilyResume(p, plans, offer, state.autoResumes ?? [], autoResumeEnabled);
  const [planId, runId] = [p.id, offer.runId];
  const actions = [];
  if (st.resumedIn) actions.push(planResumedLink(st.resumedIn));
  else if (st.offer) actions.push(resumeButton(runId, null, planContinuedBy(state.tasks ?? [], runId)));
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
