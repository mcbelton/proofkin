// Proofkin web UI: a plan run and the runs that resume it, as one family in Tasks. A run's
// resumes show inside its card as its children (a second resume under the first), the outer
// card sums up the family's newest run, a failed step an earlier run left shows resumed, and
// only the newest run offers Resume…: an earlier one links to the run that resumed it ("Resumed
// in plan N"). A stopped run the boss will resume by itself says when, with Resume now. What
// the page reads comes from GET /api/state and /api/runs (`run_links`, `auto_resumes`): nothing
// is inferred. The pure helpers at the top are tested in node (tests/plan_family.test.cjs); the
// rest uses app.js and resume.js helpers (el, api, toast, stamp, state, renderTasks, openRun,
// resumeButton) when it runs.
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
  return plans;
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
  planResumeNowBusy.add(runId);
  planResumeNowErrors.delete(runId);
  renderTasks();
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
      const card = r.plan != null ? document.getElementById(`plan-${r.plan}`) : null;
      if (card) {
        card.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
        card.focus();
      } else if (r.run != null) {
        openRun(r.run);
      } else {
        toast(`Plan ${r.plan} isn't in Tasks any more`, "error");
      }
    },
  }, r.text);
}

/** Plan `p`'s Resume… controls (`plans`, its family; `offer`, what resumeOffer says of it),
 * as planFamilyResume says with the pending automatic resumes and the owner's setting:
 * `actions` for its title line, and `line`, what it says of resuming below it, or null. */
function planResumeParts(p, plans, offer) {
  const st = planFamilyResume(p, plans, offer, state.autoResumes ?? [], autoResumeEnabled);
  const [planId, runId] = [p.id, offer.runId];
  const actions = [];
  if (st.resumedIn) actions.push(planResumedLink(st.resumedIn));
  else if (st.offer) actions.push(resumeButton(runId));
  let line = null;
  if (st.pending) {
    const busy = planResumeNowBusy.has(runId);
    line = el("div", { class: "plan-auto" },
      el("p", { class: "task-meta", id: `resume-auto-${planId}`, text: planFamilyPendingText(st.pending) }),
      el("button", {
        type: "button", class: "btn small", id: `resume-now-${planId}`, disabled: busy,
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
  return { actions, line };
}
