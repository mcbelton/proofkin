// The workflow designer: a plan edited on its graph (ui/plan-graph.js), in the plan
// editor's Graph view. Each edit (a step added or deleted, an arrow drawn or removed, what
// a step applies, an option set in the side panel) rewrites only the lines of the steps it
// changes, through ui/plan-text.js: the plan's text stays the source of truth, and its
// comments and the lines the edit didn't change stay as they were. Editing the text draws
// the graph again; undo and redo go back and forth through the edits. Every action works
// from the keyboard; dragging from a step's handle to another is a shortcut for "runs
// after". The pure edits are tested without a page (tests/plan_designer.test.cjs). Text
// goes in with textContent only.
"use strict";

const planDesigner = (() => {
  // Step names: letters, digits, '-', '_' or '.', not starting with '.' (src/plan.rs).
  const NAME = /^(?!\.)[A-Za-z0-9._-]{1,64}$/;
  /// What a new step does until you say (the plan check refuses to run it as is).
  const TODO = "What to do";
  // The reasoning levels a step may ask for (src/models.rs EFFORTS).
  const EFFORTS = ["minimal", "low", "medium", "high", "xhigh", "max"];
  const TIMEOUTS = [["", "No limit"], ["10m", "10 minutes"], ["30m", "30 minutes"], ["1h", "An hour"],
    ["2h", "2 hours"], ["6h", "6 hours"], ["1d", "A day"]];
  const PROVIDERS = [["copilot", "Copilot"], ["claude", "Claude"], ["codex", "Codex"]];
  const AVAILABILITY = [["online", "Brings the peer online"], ["pause", "Pauses the peer"], ["offline", "Takes the peer offline"]];
  const HISTORY = 200;

  // ---------- the plan's steps, and writing them back ----------

  /// The plan's steps as planText.parsePlan reads them (unnamed ones named as the graph
  /// names them), each with the lines it is on: its line (`row`), the last line of its task
  /// text (`last`), its indentation, and how it was written (`was`, `wasMore`).
  function model(text) {
    const rows = text.split("\n");
    const kinds = planText.lineKinds(text);
    const plan = planText.parsePlan(text);
    const heads = [];
    kinds.forEach((k, i) => {
      if (k.kind === "step") heads.push(i);
    });
    const steps = plan.steps.map((s, src) => {
      const row = heads[src];
      let last = row;
      while (last + 1 < rows.length && kinds[last + 1].kind === "text" && kinds[last + 1].head === row) last++;
      return {
        ...s, after: [...s.after], options: [...s.options], src, row, last,
        indent: rows[row].match(/^\s*/)[0], was: planText.formatStep(s), wasMore: s.more,
        named: planText.parseStep(rows[row]).id != null,
      };
    });
    return { rows, steps, plan };
  }

  /// Lines that continue a step's task text: indented under it.
  const continued = (more, indent) => (more ? more.split("\n").map((l) => (l ? `${indent}  ${l}` : "")) : []);

  /// `text` with its steps written as `steps` (model(text)'s, changed): a step that changed
  /// is written again on its own line (its task text under it only if that changed), one
  /// that is gone goes with its task text, a new one (no `src`) goes after the step before
  /// it in `steps`. Every other line stays as it was.
  function write(text, steps) {
    const { rows, steps: was } = model(text);
    const stepLines = (s, indent) => [indent + planText.formatStep(s), ...continued(s.more, indent)];
    if (!was.length) {
      const fresh = steps.flatMap((s) => stepLines(s, ""));
      if (!fresh.length) return text;
      return text + (!text || text.endsWith("\n") ? "" : "\n") + fresh.join("\n");
    }
    const kept = new Map(steps.filter((s) => s.src != null).map((s) => [s.src, s]));
    const added = new Map();
    let prev = -1;
    for (const s of steps) {
      if (s.src != null) prev = s.src;
      else (added.get(prev) ?? added.set(prev, []).get(prev)).push(s);
    }
    const at = new Map(was.map((w) => [w.row, w]));
    // A step written without a name gets its name once another step comes to name it.
    const named = (list) => new Set(list.flatMap((s) => [...s.after, applyOf(s)]));
    const [before, now] = [named(was), named(steps)];
    const out = [];
    for (let r = 0; r < rows.length; r++) {
      const w = at.get(r);
      if (!w) {
        out.push(rows[r]);
        continue;
      }
      if (w.src === 0) for (const s of added.get(-1) ?? []) out.push(...stepLines(s, w.indent));
      const s = kept.get(w.src);
      if (s) {
        const line = planText.formatStep(s);
        const keep = line === w.was && (w.named || before.has(s.id) || !now.has(s.id));
        out.push(keep ? rows[r] : w.indent + line);
        if (s.more === w.wasMore) out.push(...rows.slice(r + 1, w.last + 1));
        else out.push(...continued(s.more, w.indent));
      }
      for (const n of added.get(w.src) ?? []) out.push(...stepLines(n, w.indent));
      r = w.last;
    }
    return out.join("\n");
  }

  /// Makes `change(steps)` on the plan's steps and writes them back: {text, select, said},
  /// or {error} (the text unchanged) if the change doesn't fit.
  function edit(text, change) {
    const { steps } = model(text);
    const result = change(steps) ?? {};
    if (result.error) return result;
    return { ...result, text: write(text, steps) };
  }

  const find = (steps, id) => steps.find((s) => s.id === id);
  const applyOf = (s) => planText.valuesOf(s, "apply")[0] ?? null;
  const missing = (id) => ({ error: `There is no step ${id}.` });

  /// Edits step `id` with `change(step, steps)`.
  const onStep = (text, id, change) => edit(text, (steps) => {
    const s = find(steps, id);
    return s ? change(s, steps) : missing(id);
  });

  /// Whether `to` running after `from` would make a loop: `from` waits for `to` already.
  const loops = (steps, from, to) => from === to || planText.dependents({ steps }, to).has(from);
  const loopError = (steps, from, to) => (from === to ? planText.ERRORS.ownStep(to)
    : `${to} can't run after ${from}: ${from} already runs after ${to}, so neither could start.`);

  /// What kind of step a new step of graph kind `kind` (planGraph.KINDS) is, where it runs
  /// unless `target` says, and what it does until you say.
  function newStep(id, kind, after, target) {
    const s = {
      id, after: after ? [after] : [], approve: kind === "approval", team: kind === "team", pr: kind === "pr",
      availability: kind === "availability" ? "online" : null, target: null, using: null, options: [],
      todo: "", more: "", notes: [], src: null,
    };
    if (kind === "workiq") s.target = planText.WORKIQ;
    else if (kind === "approval") s.target = (target ?? "@me").split(":")[0];
    // A step that runs a model needs who runs it, or its line has no name: any peer does.
    else s.target = target ?? (kind === "model" || kind === "squad" ? "#any" : null);
    s.todo = s.pr || s.availability ? "" : TODO;
    return s;
  }

  /// Adds a step of `kind` (one of planGraph.KINDS) after the plan's last step, running
  /// after step `after` if given, on `target` if given.
  function addStep(text, { kind = "model", after = null, target = null } = {}) {
    return edit(text, (steps) => {
      const ids = steps.map((s) => s.id);
      let n = steps.length + 1;
      while (ids.includes(`step${n}`)) n++;
      const s = newStep(`step${n}`, kind, after && ids.includes(after) ? after : null, target);
      steps.push(s);
      return { select: s.id, said: `Added step ${s.id}` };
    });
  }

  /// Deletes step `id` with its task text; steps that ran after it or applied its work no
  /// longer do. Comments stay.
  function removeStep(text, id) {
    return edit(text, (steps) => {
      const at = steps.findIndex((s) => s.id === id);
      if (at < 0) return missing(id);
      steps.splice(at, 1);
      for (const s of steps) {
        s.after = s.after.filter((d) => d !== id);
        if (applyOf(s) === id) planText.setValues(s, "apply", null);
      }
      return { select: null, said: `Deleted step ${id}` };
    });
  }

  /// An arrow from step `from` to step `to`: `to` runs after `from`.
  function connect(text, from, to) {
    return edit(text, (steps) => {
      const [a, b] = [find(steps, from), find(steps, to)];
      if (!a) return missing(from);
      if (!b) return missing(to);
      if (b.after.includes(from)) return { error: `${to} already runs after ${from}.` };
      if (loops(steps, from, to)) return { error: loopError(steps, from, to) };
      b.after.push(from);
      return { select: to, said: `${to} now runs after ${from}` };
    });
  }

  /// Removes the arrow from `from` to `to`: `to` no longer runs after it, nor applies its work.
  function disconnect(text, from, to) {
    return onStep(text, to, (s) => {
      if (!s.after.includes(from) && applyOf(s) !== from) return { error: `${to} doesn't run after ${from}.` };
      s.after = s.after.filter((d) => d !== from);
      if (applyOf(s) === from) planText.setValues(s, "apply", null);
      return { said: `${to} no longer runs after ${from}` };
    });
  }

  /// Sets what step `id` applies: it starts from the work of step `from` (null: from none),
  /// and so runs after it.
  function setApply(text, id, from) {
    return onStep(text, id, (s, steps) => {
      if (!from) {
        planText.setValues(s, "apply", null);
        return { said: `${id} applies no other step's work` };
      }
      if (!planText.takesOption(s, "apply")) return { error: `Step ${id} can't apply another step's work.` };
      if (!find(steps, from)) return missing(from);
      if (!s.after.includes(from)) {
        if (loops(steps, from, id)) return { error: loopError(steps, from, id) };
        s.after.push(from);
      }
      planText.setValues(s, "apply", from);
      return { said: `${id} applies the work of ${from}` };
    });
  }

  /// Sets who runs step `id` (a sign-off: who signs it off). Moving to or from @workiq
  /// takes out what the other can't have (planText.setTarget).
  function setTarget(text, id, target) {
    return onStep(text, id, (s) => {
      planText.setTarget(s, target || null);
      if (s.approve) s.target = s.target?.split(":")[0] ?? null;
      return { said: `${id} runs on ${s.target ?? "no one yet"}` };
    });
  }

  /// Sets step `id`'s option `key` (verify, model, effort, attempts, timeout, issue, skill,
  /// context, ...) to `values`; none removes it. Without checks it has no tries either.
  function setOption(text, id, key, values) {
    return onStep(text, id, (s) => {
      planText.setValues(s, key, values);
      if (key === "verify" && !planText.valuesOf(s, "verify").length) planText.setValues(s, "attempts", null);
      const now = planText.valuesOf(s, key);
      return { said: now.length ? `${id}: ${key}=${now.join(",")}` : `${id}: no ${key}` };
    });
  }

  /// Sets the provider step `id` runs with (copilot, the default, writes none).
  function setUsing(text, id, using) {
    return onStep(text, id, (s) => {
      s.using = using && using !== "copilot" ? using : null;
      return { said: `${id} runs with ${using || "copilot"}` };
    });
  }

  /// Sets what an availability step does to its peer: online, pause or offline.
  function setAvailability(text, id, which) {
    return onStep(text, id, (s) => {
      s.availability = which;
      if (which !== "offline") s.now = false;
      return { said: `${id}: ${which}` };
    });
  }

  /// Sets step `id`'s instructions, in Markdown: the first line on its line, the rest
  /// under it, indented.
  function setTask(text, id, task) {
    return onStep(text, id, (s) => {
      planText.setTask(s, task.replace(/\s+$/, ""));
      return { said: `${id}'s instructions changed` };
    });
  }

  /// Renames step `from` to `to`, and where other steps run after it or apply its work.
  function renameStep(text, from, to) {
    return edit(text, (steps) => {
      if (!find(steps, from)) return missing(from);
      if (to === from) return {};
      if (!NAME.test(to)) return { error: "Use letters, digits, '-', '_' or '.'" };
      if (planText.KEYWORDS.has(to)) return { error: `${to} is reserved; choose another step name` };
      if (find(steps, to)) return { error: `There is already a step called ${to}` };
      planText.renameStep({ steps }, from, to);
      return { select: to, said: `Renamed ${from} to ${to}` };
    });
  }

  /// The plan check's problems (POST /api/plans/check, for plan `text`), each on the step
  /// it names or whose line (or a line of whose task text) it is about.
  function problemsOn(text, check) {
    if (!check) return [];
    const kinds = planText.lineKinds(text);
    const byRow = new Map(model(text).steps.map((s) => [s.row, s.id]));
    const stepAt = (n) => {
      const k = kinds[n - 1];
      return k ? byRow.get(k.kind === "text" ? k.head : n - 1) ?? null : null;
    };
    return (check.problems ?? [])
      .flatMap((p) => (/^line \d+: /.test(p.message) ? p.message.split("\n").map((message) => ({ ...p, message })) : [p]))
      .map((p) => {
        const line = /^line (\d+): /.exec(p.message);
        return { step: p.step ?? (line ? stepAt(Number(line[1])) : null), error: Boolean(p.error), message: p.message };
      });
  }

  /// Undo and redo: the plan's text before each edit, and after each undone one.
  function history() {
    const back = [];
    const forth = [];
    return {
      record(before, label) {
        back.push({ text: before, label });
        if (back.length > HISTORY) back.shift();
        forth.length = 0;
      },
      undo(current) {
        const e = back.pop();
        if (e) forth.push({ text: current, label: e.label });
        return e ?? null;
      },
      redo(current) {
        const e = forth.pop();
        if (e) back.push({ text: current, label: e.label });
        return e ?? null;
      },
      canUndo: () => back.length > 0,
      canRedo: () => forth.length > 0,
      clear() {
        back.length = 0;
        forth.length = 0;
      },
    };
  }

  // ---------- the designer on the page ----------

  let seq = 0;

  function html(tag, attrs = {}, ...kids) {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (v == null || v === false) continue;
      if (k === "text") node.textContent = v;
      else node.setAttribute(k, v === true ? "" : String(v));
    }
    for (const kid of kids) if (kid != null) node.append(kid);
    return node;
  }

  const option = (value, text, chosen) => {
    const o = html("option", { value, text });
    if (value === chosen) o.selected = true;
    return o;
  };

  /// The graph kinds a step can be added as, in the order the toolbar offers them.
  const ADDABLE = ["model", "squad", "approval", "pr", "team", "workiq", "availability"];

  /// Builds the designer in `box`: its toolbar, the graph, its side panel and its status
  /// line. `opts`: getText() and setText(text) (the plan editor's text: setting it draws the
  /// graph again and checks the plan), choices(step) (what the panel suggests: targets,
  /// models, checks, skills, topics and defaultTarget(kind)), markdown(textarea) (the box
  /// that shows its Markdown, or the textarea) and goToLine(index) (the Text view, on a step's line).
  function mount(box, opts) {
    const id = `pd-${++seq}`;
    const d = { id, box, opts, selected: null, problems: [], history: history(), drawn: null, panelKey: null, timer: null };
    d.kind = html("select", { id: `${id}-kind`, "aria-describedby": `${id}-help` },
      ...ADDABLE.map((k) => option(k, planGraph.KINDS[k], "model")));
    d.add = html("button", { type: "button", class: "btn small", "data-key": "add", text: "Add step" });
    d.remove = html("button", { type: "button", class: "btn small danger", "data-key": "delete", text: "Delete step", title: "Delete the chosen step (Delete)" });
    d.undo = html("button", { type: "button", class: "btn small", "data-key": "undo", text: "Undo", title: "Undo (Ctrl+Z)", "aria-keyshortcuts": "Control+Z" });
    d.redo = html("button", { type: "button", class: "btn small", "data-key": "redo", text: "Redo", title: "Redo (Ctrl+Y or Ctrl+Shift+Z)", "aria-keyshortcuts": "Control+Y Control+Shift+Z" });
    d.error = html("p", { class: "form-error pd-error", id: `${id}-error`, role: "alert" });
    d.status = html("p", { class: "visually-hidden", role: "status", "aria-live": "polite" });
    d.graph = html("div", { class: "pd-graph" });
    d.panel = html("aside", { class: "pd-panel", "aria-labelledby": `${id}-panel-h` });
    d.root = html("div", { class: "pd" },
      html("div", { class: "pd-tools", role: "group", "aria-label": "Edit the plan's steps" },
        html("span", { class: "pd-add" }, html("label", { for: `${id}-kind`, text: "New step" }), d.kind, d.add),
        d.remove, html("span", { class: "pd-history" }, d.undo, d.redo)),
      html("p", { class: "muted small pd-help", id: `${id}-help`, text: "Enter on a step edits it in the panel beside the graph, Escape there goes back to it; Delete deletes it; Ctrl+Z undoes and Ctrl+Y redoes. Each edit rewrites the plan's text, keeping its comments." }),
      d.error,
      html("div", { class: "pd-body" }, d.graph, d.panel),
      d.status);
    box.replaceChildren(d.root);

    d.add.addEventListener("click", () => {
      const kind = d.kind.value;
      const target = opts.choices?.()?.defaultTarget?.(kind) ?? null;
      if (run(d, addStep(opts.getText(), { kind, after: d.selected, target }))) {
        focusField(d, d.panel.querySelector('[data-key="target"]') && !target && kind !== "approval" && kind !== "workiq" ? "target" : "task");
      }
    });
    d.remove.addEventListener("click", () => {
      if (d.selected) removeChosen(d, d.selected);
    });
    d.undo.addEventListener("click", () => back(d, false));
    d.redo.addEventListener("click", () => back(d, true));
    d.root.addEventListener("keydown", (e) => {
      const typing = e.target.closest?.("input, textarea, select");
      const mod = (e.ctrlKey || e.metaKey) && !e.altKey;
      const key = e.key.toLowerCase();
      if (mod && !typing && (key === "z" || key === "y")) {
        e.preventDefault();
        back(d, key === "y" || e.shiftKey);
        return;
      }
      const node = e.target.closest?.(".pg-node");
      if (node && (e.key === "Delete" || e.key === "Backspace") && !mod) {
        e.preventDefault();
        removeChosen(d, node.getAttribute("data-step"));
      }
    });
    // Escape in the panel goes back to its step on the graph (not out of the editor).
    d.panel.addEventListener("keydown", (e) => {
      if (e.key !== "Escape" || !d.selected || e.target.closest?.(".md-preview, [role=\"radiogroup\"]")) return;
      const node = nodeOf(d, d.selected);
      if (!node) return;
      e.preventDefault();
      node.focus();
    });
    return {
      draw: (problems) => draw(d, problems),
      focusFirst: () => planGraph.focusFirst(d.graph) || (d.add.focus(), true),
      fit: () => planGraph.fit(d.graph),
      select: (step, focus = false) => choose(d, step, focus),
      selected: () => d.selected,
      reset: () => {
        d.history.clear();
        d.selected = null;
        d.problems = [];
        d.drawn = null;
        d.panelKey = null;
      },
    };
  }

  const nodeOf = (d, step) => [...d.graph.querySelectorAll(".pg-node")].find((g) => g.getAttribute("data-step") === step) ?? null;

  /// Says `text` to screen readers (and shows an error where the toolbar is).
  function say(d, text, error = false) {
    d.error.textContent = error ? text : "";
    d.status.textContent = error ? "" : text ?? "";
  }

  /// Makes an edit's result: the text before it goes in the history, the text is set (the
  /// graph is drawn again and the plan checked), and what it did is said. False if refused.
  function run(d, result) {
    if (result.error) {
      say(d, result.error, true);
      return false;
    }
    const before = d.opts.getText();
    if (result.select !== undefined) d.selected = result.select;
    if (result.text === undefined || result.text === before) {
      draw(d);
      return true;
    }
    d.history.record(before, result.said ?? "an edit");
    d.opts.setText(result.text);
    if (d.drawn !== result.text) draw(d);
    else tools(d);
    say(d, result.said);
    return true;
  }

  /// Undo (or redo, `forth`): the text as it was before the edit (or after it).
  function back(d, forth) {
    const now = d.opts.getText();
    const e = forth ? d.history.redo(now) : d.history.undo(now);
    if (!e) {
      say(d, forth ? "Nothing to redo" : "Nothing to undo");
      return;
    }
    d.opts.setText(e.text);
    if (d.drawn !== e.text) draw(d);
    else tools(d);
    say(d, `${forth ? "Redid" : "Undid"}: ${e.label}`);
  }

  /// Deletes step `step`; focus goes to the step after it in the plan, or before it.
  function removeChosen(d, step) {
    const ids = planText.parsePlan(d.opts.getText()).steps.map((s) => s.id);
    const at = ids.indexOf(step);
    if (!run(d, removeStep(d.opts.getText(), step))) return;
    d.status.textContent = `Deleted step ${step}: Ctrl+Z brings it back`;
    const next = ids[at + 1] ?? ids[at - 1];
    ((next && next !== step && nodeOf(d, next)) || d.add).focus();
  }

  /// Chooses step `step` for the panel; `focus`: its first field takes the focus.
  function choose(d, step, focus) {
    d.selected = step;
    say(d, "");
    draw(d);
    if (focus) focusField(d, "name");
  }

  function focusField(d, key) {
    d.panel.querySelector(`[data-key="${key}"]`)?.focus();
  }

  /// The toolbar's buttons, as the history and the choice allow. They stay focusable.
  function tools(d) {
    const set = (b, on) => b.setAttribute("aria-disabled", String(!on));
    set(d.undo, d.history.canUndo());
    set(d.redo, d.history.canRedo());
    set(d.remove, Boolean(d.selected));
    d.remove.textContent = d.selected ? `Delete step ${d.selected}` : "Delete step";
  }

  /// Draws the graph from the plan's text (with the plan check's `problems`, by step, when
  /// given) and the panel for the chosen step.
  function draw(d, problems) {
    if (problems) d.problems = problems;
    const text = d.opts.getText();
    const parsed = planText.parsePlan(text);
    if (d.selected && !parsed.steps.some((s) => s.id === d.selected)) d.selected = null;
    d.drawn = text;
    planGraph.show(d.graph, planGraph.fromPlan(parsed), {
      label: "The plan's steps",
      problems: d.problems,
      selected: d.selected,
      onActivate: (n) => choose(d, n.id, true),
      actionLabel: "Edit it",
      onConnect: (a, b) => run(d, connect(d.opts.getText(), a.id, b.id)),
    });
    tools(d);
    // While a field of the panel has the focus, the panel waits until the focus has moved
    // on (a change is made as you leave a field), then puts it back where it is.
    if (d.panel.contains(document.activeElement)) {
      clearTimeout(d.timer);
      d.timer = setTimeout(() => panel(d), 0);
    } else {
      panel(d);
    }
  }

  // ---------- the side panel ----------

  /// A field: its label above it, its hint and its error below.
  function field(d, key, label, control, hint) {
    const cid = `${d.id}-${key}`;
    control.id ||= cid;
    control.setAttribute("data-key", key);
    const own = control.getAttribute("aria-describedby");
    control.setAttribute("aria-describedby", [own, hint ? `${cid}-hint` : null, `${cid}-error`].filter(Boolean).join(" "));
    return html("div", { class: "pd-field" },
      html("label", { for: control.id, text: label }),
      control.box ?? control,
      hint ? html("p", { class: "muted small", id: `${cid}-hint`, text: hint }) : null,
      html("p", { class: "form-error", id: `${cid}-error`, role: "alert", "data-error": key }));
  }

  /// Makes a field's edit: refused, its error shows under it and what was typed stays.
  function change(d, key, result, control) {
    const error = d.panel.querySelector(`[data-error="${key}"]`);
    if (result.error) {
      if (error) error.textContent = result.error;
      control?.setAttribute("aria-invalid", "true");
      return;
    }
    if (error) error.textContent = "";
    control?.removeAttribute("aria-invalid");
    run(d, result);
  }

  const words = (value) => value.split(/[\s,]+/).filter(Boolean);
  const isPrTarget = (t) => /^[@#][^:]+:.+/.test(t) && !planText.isWorkiq(t) && !t.startsWith("@me:");

  /// Why `value` can't be who runs step `s`, if it can't.
  function targetError(s, value) {
    if (!value) return s.pr || s.team || s.availability ? null : s.approve ? "Say who signs it off: @me, or a teammate's @name" : "Say who runs it: @peer:folder or #squad";
    if (!/^[@#][^\s,]+$/.test(value)) return "Start with @ for a peer or a person, or # for a squad, with no spaces";
    if (s.approve && value.startsWith("#")) return planText.ERRORS.squadSignoff;
    if (s.availability && !planText.isAvailabilityTarget(value)) return planText.ERRORS.availabilityTarget;
    if (s.pr && !isPrTarget(value)) return planText.ERRORS.prTarget;
    if ((s.approve || s.team) && planText.isWorkiq(value)) return planText.ERRORS.workiqKind;
    return null;
  }

  /// What a step's target field says, by its kind.
  function targetHint(kind) {
    return {
      approval: "Who signs it off: @me (you) or a teammate (@name)",
      pr: "Whose clone opens it: @peer:folder or #squad:folder",
      team: "Whose team does it: @peer:folder with a team plan, or #squad",
      availability: "The peer to bring online, pause or take offline (@peer)",
      workiq: "@workiq: Microsoft 365 Copilot answers; a peer (@peer:folder) or squad (#squad) makes it a model step",
    }[kind] ?? "A peer in one of its folders (@peer:folder), or any member of a squad (#squad)";
  }

  /// A text field whose words are a list option's values (verify, skill, context).
  function listField(d, s, key, label, hint, offered = []) {
    const input = html("input", { type: "text", class: "mono", spellcheck: "false", autocomplete: "off" });
    input.value = planText.valuesOf(s, key).join(", ");
    input.addEventListener("change", () => change(d, key, setOption(d.opts.getText(), s.id, key, words(input.value)), input));
    const more = offered.length ? `${hint} Offered: ${offered.join(", ")}.` : hint;
    return field(d, key, label, input, more);
  }

  function selectField(d, key, label, choices, value, onChange, hint) {
    const select = html("select", {}, ...choices.map(([v, text]) => option(v, text, value)));
    if (value && !choices.some(([v]) => v === value)) select.append(option(value, value, value));
    select.value = value;
    select.addEventListener("change", () => onChange(select.value, select));
    return field(d, key, label, select, hint);
  }

  /// The panel for the chosen step: what it is, the check's problems with it, and its
  /// options, each made as you leave its field.
  function panel(d) {
    const text = d.opts.getText();
    const { steps } = model(text);
    const s = d.selected ? find(steps, d.selected) : null;
    const key = s ? JSON.stringify([s.id, s.was, s.more, steps.map((o) => [o.id, o.after])]) : `none:${steps.length}`;
    const problems = s ? d.problems.filter((p) => p.step === s.id) : [];
    const list = problems.length ? html("ul", { class: "pd-problems", "aria-label": `The plan check's problems with ${s.id}` },
      ...problems.map((p) => html("li", { class: p.error ? "bad" : "warn" },
        html("strong", { text: p.error ? "Error: " : "Warning: " }), p.message.replace(/^line \d+: /, "")))) : null;
    if (key === d.panelKey) {
      d.panel.querySelector(".pd-problems-box")?.replaceChildren(...(list ? [list] : []));
      return;
    }
    const focused = d.panel.contains(document.activeElement) ? document.activeElement.getAttribute?.("data-key") : null;
    d.panelKey = key;
    const head = html("h3", { id: `${d.id}-panel-h`, class: "pd-h", tabindex: "-1", text: s ? `Step ${s.id}` : "Step options" });
    if (!s) {
      d.panel.replaceChildren(head, html("p", { class: "muted small", text: steps.length
        ? "Choose a step to edit it here: click it, or Tab to it and press Enter."
        : "No steps yet: choose a kind and Add step." }));
      return;
    }
    const kind = planGraph.fromPlan({ steps: [s] }).nodes[0].kind;
    const choices = d.opts.choices?.(s) ?? {};
    const fields = [];

    const name = html("input", { type: "text", class: "mono", spellcheck: "false", autocomplete: "off" });
    name.value = s.id;
    name.addEventListener("change", () => change(d, "name", renameStep(d.opts.getText(), s.id, name.value.trim()), name));
    fields.push(field(d, "name", "Name", name, "Letters, digits, '-', '_' or '.'; steps that run after it follow a new name"));

    if (s.availability) {
      fields.push(selectField(d, "availability", "What it does", AVAILABILITY, s.availability,
        (v) => change(d, "availability", setAvailability(d.opts.getText(), s.id, v))));
    }
    const listId = `${d.id}-targets`;
    const target = html("input", { type: "text", class: "mono", spellcheck: "false", autocomplete: "off", list: listId });
    target.value = s.target ?? "";
    target.addEventListener("change", () => {
      const value = target.value.trim();
      const why = targetError(s, value);
      change(d, "target", why ? { error: why } : setTarget(d.opts.getText(), s.id, value), target);
    });
    fields.push(field(d, "target", s.approve ? "Who signs it off" : "Where it runs", target, targetHint(kind)),
      html("datalist", { id: listId }, ...(choices.targets ?? []).map(([v, label]) => html("option", { value: v, text: label }))));

    const runsModel = !s.approve && !s.team && !s.pr && !s.availability && !planText.isWorkiq(s.target);
    if (runsModel) {
      fields.push(selectField(d, "using", "Provider", PROVIDERS, s.using ?? "copilot",
        (v) => change(d, "using", setUsing(d.opts.getText(), s.id, v)), "Which of the peer's providers runs it"));
    }
    if (planText.takesOption(s, "model")) {
      const modelsId = `${d.id}-models`;
      const model = html("input", { type: "text", class: "mono", spellcheck: "false", autocomplete: "off", list: modelsId, placeholder: "Its default" });
      model.value = planText.valuesOf(s, "model")[0] ?? "";
      model.addEventListener("change", () => {
        const value = model.value.trim();
        change(d, "model", /\s/.test(value) ? { error: "A model's name has no spaces" }
          : setOption(d.opts.getText(), s.id, "model", value || null), model);
      });
      fields.push(field(d, "model", "Model", model, "Empty: the plan's model, or its peer's default"),
        html("datalist", { id: modelsId }, ...(choices.models ?? []).map((m) => html("option", { value: m }))));
    }
    if (planText.takesOption(s, "effort")) {
      fields.push(selectField(d, "effort", "Reasoning effort", [["", "Its default"], ...EFFORTS.map((e) => [e, e])],
        planText.valuesOf(s, "effort")[0] ?? "", (v) => change(d, "effort", setOption(d.opts.getText(), s.id, "effort", v || null)),
        "How hard the model reasons; its peer must allow it"));
    }
    if (planText.takesOption(s, "verify")) {
      fields.push(listField(d, s, "verify", "Checks", "Run after the step as signed proof of its work, comma-separated.", choices.checks ?? []));
    }
    if (planText.takesOption(s, "attempts") && planText.valuesOf(s, "verify").length) {
      fields.push(selectField(d, "attempts", "Attempts", [1, 2, 3, 4, 5].map((n) => [String(n), n === 1 ? "Once" : `Up to ${n} times`]),
        planText.valuesOf(s, "attempts")[0] ?? "1",
        (v) => change(d, "attempts", setOption(d.opts.getText(), s.id, "attempts", v === "1" ? null : v)),
        "How many times the model tries while its checks fail, each told what failed"));
    }
    if (planText.takesOption(s, "timeout")) {
      fields.push(selectField(d, "timeout", "Timeout", TIMEOUTS, planText.valuesOf(s, "timeout")[0] ?? "",
        (v) => change(d, "timeout", setOption(d.opts.getText(), s.id, "timeout", v || null)),
        "The longest it may take; then it is cancelled"));
    }
    if (planText.takesOption(s, "issue")) {
      const issue = html("input", { type: "text", class: "mono", spellcheck: "false", autocomplete: "off", placeholder: "#12 or owner/repo#12" });
      issue.value = planText.valuesOf(s, "issue")[0] ?? "";
      issue.addEventListener("change", () => {
        const value = issue.value.trim();
        const named = value ? planText.namedIssue(value) : null;
        change(d, "issue", value && !named ? { error: "Give an issue as #12 or owner/repo#12" }
          : setOption(d.opts.getText(), s.id, "issue", named ? planText.issueRef(named) : null), issue);
      });
      fields.push(field(d, "issue", "Issue", issue, "The issue it works on: it gets the issue's text"));
    }
    if (planText.takesOption(s, "skill")) {
      fields.push(listField(d, s, "skill", "Skills", "Instructions its model follows, comma-separated.", choices.skills ?? []));
    }
    if (planText.takesOption(s, "context")) {
      fields.push(listField(d, s, "context", "Context", "Knowledge topics put in its prompt, comma-separated (all: every topic).", choices.topics ?? []));
    }

    // What it runs after: the arrows into it, made and removed from the keyboard.
    const circular = planText.dependents({ steps }, s.id);
    const others = steps.map((o) => o.id).filter((o) => o !== s.id && (!circular.has(o) || s.after.includes(o)));
    const boxes = others.map((o) => {
      const box = html("input", { type: "checkbox", "data-key": `after-${o}` });
      box.checked = s.after.includes(o);
      box.addEventListener("change", () => change(d, "after",
        box.checked ? connect(d.opts.getText(), o, s.id) : disconnect(d.opts.getText(), o, s.id)));
      return html("label", { class: "pd-check" }, box, html("span", { class: "mono", text: o }));
    });
    fields.push(html("fieldset", { class: "pd-field pd-after" },
      html("legend", { text: "Runs after" }),
      boxes.length ? html("div", { class: "pd-checks" }, ...boxes) : null,
      html("p", { class: "muted small", text: boxes.length
        ? `Each is an arrow into ${s.id}: it starts once they are done.${circular.size ? " Steps that run after it aren't listed." : ""}`
        : "No other step it could run after." }),
      html("p", { class: "form-error", role: "alert", "data-error": "after" })));
    if (planText.takesOption(s, "apply")) {
      const from = [...new Set([...s.after, ...(applyOf(s) ? [applyOf(s)] : [])])];
      fields.push(selectField(d, "apply", "Applies the work of", [["", "No step: it starts from the folder as it is"], ...from.map((o) => [o, o])],
        applyOf(s) ?? "", (v) => change(d, "apply", setApply(d.opts.getText(), s.id, v || null)),
        planText.isWorkiq(s.target) ? "Makes the Microsoft 365 changes that step proposed"
          : "Starts from that step's work (its commit); its arrow is dashed"));
    }
    if (!s.availability) {
      const task = html("textarea", { rows: 5, spellcheck: "true" });
      task.value = planText.isTodo(planText.taskOf(s)) ? "" : planText.taskOf(s);
      task.placeholder = s.approve ? "What the approver checks" : s.pr ? "Its title (empty: the title of the work it opens)" : "What to do";
      task.addEventListener("change", () => change(d, "task", setTask(d.opts.getText(), s.id, task.value), task));
      const label = s.approve ? "What to check" : s.pr ? "Title" : kind === "workiq" ? "What to ask" : "Instructions";
      task.box = d.opts.markdown?.(task) ?? null;
      fields.push(field(d, "task", label, task, "In Markdown: its first line goes on the step's line, the rest under it"));
    }
    const line = d.opts.goToLine ? html("button", { type: "button", class: "btn small", "data-key": "line", text: "Show its line in the text" }) : null;
    line?.addEventListener("click", () => d.opts.goToLine(steps.indexOf(s)));
    const remove = html("button", { type: "button", class: "btn small danger", "data-key": "delete-step", text: `Delete step ${s.id}` });
    remove.addEventListener("click", () => removeChosen(d, s.id));
    d.panel.replaceChildren(head,
      html("p", { class: "muted small", text: `${planGraph.KINDS[kind]}. Changes are made as you leave a field; Escape goes back to the step.` }),
      html("div", { class: "pd-problems-box" }, ...(list ? [list] : [])),
      ...fields,
      html("div", { class: "pd-actions" }, line, remove));
    if (focused) focusField(d, focused);
  }

  return {
    model, write, addStep, removeStep, connect, disconnect, setApply, setTarget, setOption, setUsing,
    setAvailability, setTask, renameStep, problemsOn, history, mount, ADDABLE, EFFORTS,
  };
})();
