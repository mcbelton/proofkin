// ---------- recommended factory agents (#3048) ----------
// The plan check's `agents` ({ recommendations, kept }, src/plan/agent_picks.rs): the proven
// factory agents its model steps without agent= could act as, each to accept (which writes
// agent=name@version on the step), change to another agent that suits the step, or decline; and
// the release each step with agent= acts as, or why that release is unavailable. A step's own
// agent= is never offered a recommendation, and a step nothing suits shows nothing.

/// The steps with agent= that the check says something of: the factory release each acts as,
/// or why it is unavailable. An agent of the profile's own or a plugin's has neither.
function planAgentsKept(agents) {
  return (agents?.kept ?? []).filter((k) => k.release || k.unavailable);
}

/// What step `k.step`'s agent= runs as: the release it pins, its agent's active release now,
/// or why the release is unavailable, which the run never swaps for another.
function planAgentKept(k) {
  const name = k.agent.split("@")[0];
  if (k.unavailable) {
    return el("p", { class: "plan-agent-kept bad", "data-step": k.step },
      el("strong", { text: `Step ${k.step}: ` }),
      `agent=${k.agent} is unavailable: ${k.unavailable}. The run won't use another release instead: pin a release it has, or remove agent=.`);
  }
  const what = k.agent.includes("@")
    ? `acts as ${name}, release ${k.release}, as pinned.`
    : `acts as ${name}'s active release when the run starts: ${k.release} now.`;
  return el("p", { class: "plan-agent-kept", "data-step": k.step }, el("strong", { text: `Step ${k.step} ` }), what);
}

/// The release each step with agent= acts as, or why it is unavailable, under the heading of
/// the check list `box`: none when no step's agent= is a factory agent's.
function planAgentReleases(agents, box) {
  const kept = planAgentsKept(agents);
  if (!kept.length) return [];
  const id = `${box.id}-agent-releases`;
  return [el("div", { class: "plan-agents", role: "group", "aria-labelledby": id },
    el("p", { class: "plan-agents-h", id, text: "Factory agent releases" }),
    ...kept.map(planAgentKept))];
}

/// The check's factory agents for the plan in `input`, in its check list `box`: each step's
/// release, then each recommendation with what it does about it. None when it has neither.
function planCheckAgents(agents, input, box) {
  const recs = agents?.recommendations ?? [];
  const kept = planAgentsKept(agents);
  if (!recs.length && !kept.length) return [];
  const id = `${box.id}-agents`;
  return [el("div", { class: "plan-agents", role: "group", "aria-labelledby": id },
    el("p", { class: "plan-agents-h", id, text: "Factory agents" }),
    ...kept.map(planAgentKept),
    ...recs.map((r) => planAgentPick(r, input, box)))];
}

/// Recommendation `r` for its step of the plan in `input` (checked into `box`): the agent and
/// release, why it suits the step, what it needs, and Decline, Change agent… (when another
/// suits the step too) and Accept, which writes agent=name@version on the step. A refusal shows
/// in the agent's words, under it, and keeps the plan as it was.
function planAgentPick(r, input, box) {
  const id = `${input.id}-agent-${r.step}`;
  const error = el("p", { class: "form-error", id: `${id}-error`, role: "alert" });
  const decline = el("button", {
    type: "button", class: "btn small", "data-action": "decline", "aria-describedby": `${id}-h ${id}-error`,
  }, "Decline");
  const accept = el("button", {
    type: "button", class: "btn small primary", "data-action": "accept", "aria-describedby": `${id}-h ${id}-error`,
  }, `Accept ${r.pin}`);
  const others = r.others ?? [];
  const change = others.length ? el("button", {
    type: "button", class: "btn small", "data-action": "change", "aria-expanded": "false", "aria-controls": `${id}-change`,
    "aria-describedby": `${id}-h`,
  }, "Change agent…") : null;
  const actions = el("div", { class: "form-actions" }, decline, change, accept);
  const changing = change ? planAgentChange(r, id, others) : null;
  const buttons = [decline, change, accept, changing?.use, changing?.cancel].filter(Boolean);

  /// Sends `choice` for agent `pin` with `button` busy; on success the plan's text takes what
  /// the agent wrote (accept, change) and is checked again.
  const act = async (button, busy, choice, pin) => {
    if (buttonBusy(button)) return;
    error.textContent = "";
    const sent = input.value;
    const restore = markBusy(button, busy);
    const release = holdButtons(buttons.filter((b) => b !== button));
    let res;
    try {
      res = await api(`/api/plans/agents/${choice}`, {
        method: "POST", body: JSON.stringify({ text: sent, step: r.step, agent: pin }),
      });
      if (choice !== "decline" && input.value !== sent) {
        throw new Error(`The plan changed while step ${r.step} was being given ${pin}, so nothing was written: wait for the check, then try again.`);
      }
    } catch (err) {
      error.textContent = err.message;
      restore();
      release();
      button.focus();
      return;
    }
    restore();
    release();
    if (choice === "decline") {
      toast(`${r.agent} won't be recommended for step ${r.step}'s words again.`);
    } else {
      input.value = res.text;
      if (input.id === "plan-editor-text" && planBuilder.active()) planBuilder.load(input.value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
      toast(`Step ${r.step} now acts as ${pin}.`);
    }
    await checkPlan(input.value, box, input).catch(() => {});
    planAgentFocus(input, r.step, choice === "decline" ? null : pin);
  };

  decline.addEventListener("click", () => act(decline, "Declining…", "decline", r.agent));
  accept.addEventListener("click", () => act(accept, "Accepting…", "accept", r.pin));
  if (change) {
    const open = (on) => {
      changing.box.hidden = !on;
      actions.hidden = on;
      change.setAttribute("aria-expanded", String(on));
      (on ? changing.pick : change).focus();
    };
    change.addEventListener("click", () => open(true));
    changing.cancel.addEventListener("click", () => open(false));
    changing.box.addEventListener("keydown", (e) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      open(false);
    });
    changing.use.addEventListener("click", () => act(changing.use, "Changing…", "change", changing.pick.value));
  }
  return el("div", { class: "plan-agent", role: "group", "aria-labelledby": `${id}-h`, "data-step": r.step },
    el("p", { class: "plan-agent-h", id: `${id}-h` },
      el("strong", { text: `Step ${r.step}` }), ": recommended agent ", el("code", { text: r.pin }),
      r.title ? ` (${r.title})` : ""),
    el("ul", { class: "plan-agent-why", "aria-label": `Why ${r.agent} suits step ${r.step}` },
      ...(r.why ?? []).map((w) => el("li", { text: w }))),
    el("p", { class: "muted small", text: `It needs ${r.needs?.text ?? "nothing beyond the folder"}.` }),
    error, actions, changing?.box);
}

/// Change agent…'s fields for recommendation `r`: the other agents that suit its step (`others`),
/// best first, with what the chosen one brings and needs, Cancel and Use this agent.
function planAgentChange(r, id, others) {
  const pick = el("select", { id: `${id}-other`, "aria-describedby": `${id}-other-hint` },
    ...others.map((o) => el("option", { value: o.pin, text: o.title ? `${o.pin}: ${o.title}` : o.pin })));
  const hint = el("span", { class: "muted small", id: `${id}-other-hint` });
  const said = () => {
    const o = others.find((x) => x.pin === pick.value);
    hint.textContent = o ? [...(o.why ?? []), `It needs ${o.needs?.text ?? "nothing beyond the folder"}.`].join(" ") : "";
  };
  pick.addEventListener("change", said);
  said();
  const cancel = el("button", { type: "button", class: "btn small" }, "Cancel");
  const use = el("button", { type: "button", class: "btn small primary", "data-action": "use" }, "Use this agent");
  const box = el("div", { class: "plan-agent-change", id: `${id}-change`, hidden: true },
    el("label", { class: "field", for: pick.id }, el("span", { text: `Another agent for step ${r.step}` }), pick, hint),
    el("div", { class: "form-actions" }, cancel, use));
  return { box, pick, cancel, use };
}

/// After an action on step `step`'s recommendation: the focus goes where the plan now says it,
/// the step's Agent field in the builder (its task, after a decline), or its line in the text,
/// with agent=`pin` selected.
function planAgentFocus(input, step, pin) {
  if (input.id === "plan-editor-text" && planBuilder.active()) {
    const at = planText.stepIds(input.value).indexOf(step);
    $(`#plan-builder [data-key="s${at}-${pin ? "agent" : "todo"}"]`)?.focus();
    return;
  }
  if (input.id === "plan-editor-text" && $("#plan-editor-body")?.dataset.view === "graph") return;
  input.focus();
  if (!pin) return;
  const written = ` agent=${pin}`;
  let from = 0;
  for (const line of input.value.split("\n")) {
    const at = line.indexOf(written);
    if (at >= 0 && line.trimStart().startsWith(`${step} `)) {
      input.setSelectionRange(from + at + 1, from + at + written.length);
      return;
    }
    from += line.length + 1;
  }
}
