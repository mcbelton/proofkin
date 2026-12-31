// Proofkin web UI: Plan it on a board item (Board items, Plan › From an issue…). The plan
// for an issue from its open sub-issues, three levels down, and what each issue needs, as
// GET /api/tracker/items gives them (src/tracker.rs): a step per open issue at the bottom
// of the issue's open tree, after the steps that work on what it needs, so steps that need
// nothing of each other run in parallel. Draft with a model… gets the same tree and needs
// as text, and Board items shows it (shown), with what each open issue of it can be planned
// as: on its own, as one unit of work with its sub-issues (units), or not at all, because
// a plan has it already (claims). Pure: tested in node (tests/plan_tree.test.cjs,
// tests/board_items.test.cjs).
const planTree = (() => {
  "use strict";
  // The sub-issue levels under an item, as the tracker reads them (TREE_DEPTH).
  const MAX_LEVELS = 3;
  // The most steps a plan from an issue gets.
  const MAX_STEPS = 20;
  // The most issues the drafter's outline lists, and the longest title it keeps.
  const MAX_OUTLINE = 150;
  const MAX_TITLE = 150;
  // The most issues a left-out note names.
  const MAX_NAMED = 10;

  const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
  const and = (words) => (words.length < 3 ? words.join(" and ")
    : `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}`);
  const ref = (issue) => `${issue.repo ?? ""}#${issue.number}`;
  const keyOf = (repo, number) => `${(repo ?? "").toLowerCase()}#${number}`;
  const named = (issues) => (issues.length > MAX_NAMED
    ? `${issues.slice(0, MAX_NAMED).map(ref).join(", ")} and ${issues.length - MAX_NAMED} more`
    : and(issues.map(ref)));

  /** Whether tree node `a` is `n` or above it. */
  function holds(a, n) {
    for (let p = n; p; p = p.parent) if (p === a) return true;
    return false;
  }

  // An issue's URL on GitHub: its repository and number.
  const ISSUE_URL = /^https?:\/\/[^/]+\/([^/]+\/[^/]+)\/issues\/(\d+)/;
  // The titles the tracker gives the issues a run makes for its pull request and sign-off
  // steps (src/tracker.rs, step_title).
  const STEP_TITLE = /^(?:Pull request|Sign-off)(?:: |$)/;

  /** Which plan has each issue, from the plans' steps in Tasks (`tasks`): by
   * `owner/repo#N` (lower case), { plan, state, step }: the newest plan whose step works on
   * it (`issue=#N`), a running or waiting one first; `state` is that plan's ("active" while
   * a step runs or waits, else "failed", "cancelled" or "done"); `step` when a run made the
   * issue for its step. */
  function claims(tasks = []) {
    const plans = new Map();
    for (const t of tasks) {
      if (t.plan == null) continue;
      const p = plans.get(t.plan) ?? { active: false, failed: false, cancelled: false };
      if (t.status === "running" || t.status === "waiting") p.active = true;
      else if (t.status === "failed") p.failed = true;
      else if (t.status === "cancelled") p.cancelled = true;
      plans.set(t.plan, p);
    }
    const out = new Map();
    for (const t of tasks) {
      const at = ISSUE_URL.exec(t.issue?.url ?? "");
      if (!at || t.plan == null) continue;
      const p = plans.get(t.plan);
      const state = p.active ? "active" : p.failed ? "failed" : p.cancelled ? "cancelled" : "done";
      const key = `${at[1]}#${at[2]}`.toLowerCase();
      const was = out.get(key);
      const step = !t.shape?.named_issue || Boolean(was?.step);
      if (!was || state === "active" || was.state !== "active") out.set(key, { plan: t.plan, state, step });
      else was.step = step;
    }
    return out;
  }

  /** What plan has issue `node` (of the tracker `repo`), as `claims` says or its title
   * shows, or null: `held` when it is not to be planned again (a running or waiting plan
   * works on it, or a run made it for a step). */
  function claimOf(node, claimed, repo) {
    const c = claimed?.get(`${node.repo ?? repo ?? ""}#${node.number}`.toLowerCase()) ?? null;
    const step = Boolean(c?.step) || STEP_TITLE.test(node.title);
    if (!step && (!c || c.state === "done")) return null;
    return { plan: c?.plan ?? null, state: c?.state ?? null, step, held: step || c.state === "active" };
  }

  /** What claim `c` says, in parts so the plan can be a link: { lead, plan, tail, text }. */
  function claimWords(c) {
    const parts = c.state === "active" ? ["", c.plan, " works on it"]
      : c.step ? (c.plan != null ? ["a step issue of ", c.plan, ""] : ["a step issue a run made", null, ""])
        : c.state === "failed" ? ["", c.plan, " failed on it"]
          : ["", c.plan, " was cancelled on it"];
    const [lead, plan, tail] = parts;
    return { lead, plan, tail, text: `${lead}${plan != null ? `plan ${plan}` : ""}${tail}` };
  }

  /** `item`'s tree: its issues (to MAX_LEVELS levels of sub-issues), each with what it
   * needs (an issue on the board as `all` has it) and what plan has it (`claimed`, from
   * claims), the open ones at the bottom of its open tree, and what the tree leaves out:
   * the open issues a plan has (`held`), and with `only` (keys), the item's sub-issues it
   * doesn't name. `repo` is the tracker's repository. */
  function read(item, all, repo, { claimed = null, only = null } = {}) {
    const own = (r) => (!r || (repo && r.toLowerCase() === repo.toLowerCase()) ? null : r);
    const board = new Map();
    for (const i of all ?? []) {
      if (i.kind === "issue" && i.number) board.set(keyOf(own(i.repo), i.number), i);
    }
    const nodes = new Map();
    const order = [];
    const add = (issue, depth, parent) => {
      const at = own(issue.repo);
      const key = keyOf(at, issue.number);
      if (nodes.has(key)) return null;
      const node = {
        key, number: issue.number, repo: at, title: issue.title ?? "",
        url: issue.url ?? null, status: issue.status ?? null,
        open: issue.open ?? issue.state === "open",
        depth, parent, children: [], more: issue.more_children ?? 0,
        moreClosed: issue.more_closed ?? 0,
        needs: (parent ? board.get(key)?.needs : issue.needs) ?? [],
        index: order.length, raw: issue,
      };
      node.claim = claimOf(node, claimed, repo);
      nodes.set(key, node);
      order.push(node);
      const kids = issue.children ?? [];
      if (depth < MAX_LEVELS) {
        for (const kid of kids) {
          const child = add(kid, depth + 1, node);
          if (child) node.children.push(child);
        }
      } else node.more += kids.length;
      return node;
    };
    const root = add(item, 0, null);
    const leaves = [];
    const unread = [];
    const held = [];
    const walk = (node) => {
      node.walked = true;
      // Closed sub-issues left unread don't change the plan.
      if (node.more > node.moreClosed) unread.push(node);
      const open = node.children.filter((c) => c.open && (node !== root || !only || only.includes(c.key)));
      const kept = open.filter((c) => !c.claim?.held);
      held.push(...open.filter((c) => c.claim?.held));
      // An issue whose open sub-issues plans have all is left to them.
      if (kept.length) kept.forEach(walk);
      else if (!open.length) leaves.push(node);
    };
    walk(root);
    return { root, nodes, order, leaves, unread, held, board, own };
  }

  /** The steps each leaf of `tree` waits for (from what it and the issues above it need),
   * and the needs outside the tree that are still open, by leaf. */
  function dependencies(tree) {
    const { nodes, leaves, board, own } = tree;
    const waits = new Map(leaves.map((s) => [s, []]));
    const outside = new Map(leaves.map((s) => [s, []]));
    for (const leaf of leaves) {
      for (let holder = leaf; holder; holder = holder.parent) {
        for (const need of holder.needs) {
          const at = own(need.repo);
          const key = keyOf(at, need.number);
          const target = nodes.get(key);
          if (target) {
            // An issue is done through its sub-issues: needing one of them, or one
            // above it, orders nothing.
            if (holds(target, leaf) || holds(holder, target)) continue;
            if (target.walked) {
              for (const step of leaves.filter((s) => holds(target, s))) {
                if (!waits.get(leaf).some((e) => e.step === step)) {
                  waits.get(leaf).push({ step, holder, target });
                }
              }
              continue;
            }
            if (!target.open) continue;
          } else {
            const on = board.get(key);
            const open = on ? on.open : need.state ? need.state === "open" : true;
            if (!open) continue;
          }
          outside.get(leaf).push({ key, issue: { repo: at, number: need.number }, holder });
        }
      }
    }
    return { waits, outside };
  }

  /** A cycle among `waits` (each step's edges), as its edges, or null. */
  function cycleOf(steps, waits) {
    const seen = new Map();
    const path = [];
    const via = [];
    const visit = (s) => {
      seen.set(s, "open");
      path.push(s);
      for (const e of waits.get(s)) {
        if (seen.get(e.step) === "open") return [...via.slice(path.indexOf(e.step)), e];
        if (!seen.has(e.step)) {
          via.push(e);
          const found = visit(e.step);
          if (found) return found;
          via.pop();
        }
      }
      seen.set(s, "done");
      path.pop();
      return null;
    };
    for (const s of steps) {
      if (!seen.has(s)) {
        const found = visit(s);
        if (found) return found;
      }
    }
    return null;
  }

  /** What Plan it makes of `item` (with every board item `all`): { steps, waves, notes,
   * track } with each step's { node, id, after }, or { error } for a cycle, for an item a
   * plan has, or for one whose open sub-issues plans have. The issues a plan has (`claimed`,
   * from claims) are left out, and said; with `only` (keys of the item's sub-issues, as
   * `shown` gives them), the item's other sub-issues are too. `repo` is the tracker's
   * repository. */
  function build(item, all, repo, { claimed = null, only = null } = {}) {
    const tree = read(item, all, repo, { claimed, only });
    const { root, leaves, unread, held } = tree;
    if (root.claim?.held) return { error: `Can't plan ${ref(root)}: ${claimWords(root.claim).text}.` };
    if (!leaves.length) {
      return { error: `Nothing to plan in ${ref(root)}: plans have all its open sub-issues (${named(held)}).` };
    }
    const { waits, outside } = dependencies(tree);
    const cycle = cycleOf(leaves, waits);
    if (cycle) {
      const said = [...new Set(cycle.map((e) => `${ref(e.holder)} needs ${ref(e.target)}`))];
      return {
        error: `Can't plan ${ref(root)}: its issues need each other in a cycle (${and(said)}). `
          + "Change what one of them needs on GitHub, then plan it again.",
      };
    }
    const wave = new Map();
    const waveOf = (s) => {
      if (!wave.has(s)) wave.set(s, waits.get(s).reduce((w, e) => Math.max(w, waveOf(e.step) + 1), 0));
      return wave.get(s);
    };
    // In wave order, so the steps kept are all a kept step waits for.
    const sorted = [...leaves].sort((a, b) => waveOf(a) - waveOf(b) || a.index - b.index);
    const kept = sorted.slice(0, MAX_STEPS);
    const dropped = sorted.slice(MAX_STEPS);

    const used = new Set();
    const ids = new Map();
    for (const s of kept) {
      const base = s === root ? "do"
        : `i${s.number}${s.repo ? `-${s.repo.split("/").pop()}` : ""}`.replace(/[^A-Za-z0-9._-]/g, "-").slice(0, 56);
      let id = base;
      for (let n = 2; used.has(id); n++) id = `${base}-${n}`;
      used.add(id);
      ids.set(s, id);
    }
    const steps = kept.map((node) => ({
      node, id: ids.get(node), after: [...new Set(waits.get(node).map((e) => ids.get(e.step)))],
    }));
    const waves = [];
    for (const s of kept) (waves[waveOf(s)] ??= []).push(s);

    const notes = [`${plural(waves.length, "wave")}: ${waves.map((w) => w.map(ref).join(", ")).join(" → ")}`];
    const open = new Map();
    for (const s of kept) {
      for (const o of outside.get(s)) {
        if (!open.has(o.key)) open.set(o.key, { issue: o.issue, by: [] });
        const by = open.get(o.key).by;
        if (!by.includes(o.holder)) by.push(o.holder);
      }
    }
    if (open.size) {
      notes.push(`Still open outside the plan: ${[...open.values()]
        .map((o) => `${ref(o.issue)}, needed by ${and(o.by.map(ref))}`).join("; ")}`);
    }
    const left = [];
    if (dropped.length) left.push(`${named(dropped)}: a plan from an issue has at most ${MAX_STEPS} steps`);
    for (const n of held) left.push(`${ref(n)}: ${claimWords(n.claim).text}`);
    for (const n of unread) {
      const more = n.more - n.moreClosed;
      left.push(n.depth >= MAX_LEVELS
        ? `${plural(more, "sub-issue")} of ${ref(n)}, below the third level`
        : `${plural(more, "sub-issue")} of ${ref(n)} that ${more === 1 ? "wasn't" : "weren't"} read from GitHub`);
    }
    if (left.length) notes.push(`Left out: ${left.join("; ")}`);
    const track = kept.length === 1 && kept[0] === root
      ? (item.parent ? `#${item.parent}` : null)
      : ref(root);
    return { steps, waves, notes, track };
  }

  /** The plan text Plan it puts in the composer for issue `item`, or { error }: comments
   * that say its waves, its open needs outside the plan and what it leaves out, then its
   * tracking, its `kind` if given, and a step per open issue at the bottom of the tree on
   * `target` (`#any:folder`). `claimed` and `only` as for build. It is the plan before the
   * folder's plan conventions, which the agent applies to it (POST /api/plans/conventions):
   * a folder without them keeps it as it is. */
  function plan(item, all, { repo, target, kind = null, claimed = null, only = null }) {
    const built = build(item, all, repo, { claimed, only });
    if (built.error) return built;
    const lines = built.notes.map((n) => `// ${n}`);
    // Task plans default to the tasks tracker, but these issue numbers are the main tracker's.
    if (kind === "task") lines.push(`tracker: ${repo}`);
    if (built.track) lines.push(`track: ${built.track}`);
    if (kind) lines.push(`kind: ${kind}`);
    for (const s of built.steps) {
      const after = s.after.length ? ` after ${s.after.join(",")}` : "";
      lines.push(`${s.id}${after} ${target} issue=${ref(s.node)} ${s.node.title}`.trimEnd());
    }
    return { text: lines.join("\n"), steps: built.steps, waves: built.waves, notes: built.notes };
  }

  /** The state of `need` (`open`, `closed`, `merged`, or null when GitHub didn't say): as
   * `tree` or the board has the issue, else as GitHub gave it. */
  function needState(tree, need) {
    const key = keyOf(tree.own(need.repo), need.number);
    const node = tree.nodes.get(key);
    if (node) return node.open ? "open" : "closed";
    const on = tree.board.get(key);
    return on ? (on.open ? "open" : "closed") : need.state ?? null;
  }

  /** The item tree node `n` stands for, to plan it on its own: the tree's item itself, or a
   * sub-issue with what it needs and its labels from its own item on the board, tracked
   * under the issue above it. */
  function itemOf(tree, n) {
    if (!n.parent) return n.raw;
    const on = tree.board.get(n.key);
    return {
      ...n.raw, kind: "issue", open: n.open, needs: on?.needs ?? [], labels: on?.labels ?? [],
      parent: n.parent.repo ? null : n.parent.number,
    };
  }

  /** The units of work the open sub-issues of `tree`'s item make, leaving out those a plan
   * has: sub-issues that need one another (an issue in one, or under it, needs one in the
   * other), directly or through other sub-issues, are one unit. In tree order. */
  function unitsIn(tree) {
    const { root, leaves } = tree;
    const kids = root.children.filter((c) => c.walked);
    if (!kids.length) return [];
    const { waits } = dependencies(tree);
    const top = (s) => kids.find((k) => holds(k, s));
    const up = new Map(kids.map((k) => [k, k]));
    const find = (k) => (up.get(k) === k ? k : find(up.get(k)));
    for (const leaf of leaves) {
      const a = top(leaf);
      for (const e of waits.get(leaf)) {
        const b = top(e.step);
        if (a && b) up.set(find(a), find(b));
      }
    }
    const groups = new Map();
    for (const k of kids) {
      const at = find(k);
      if (!groups.has(at)) groups.set(at, []);
      groups.get(at).push(k);
    }
    return [...groups.values()];
  }

  /** How issue `item`'s open sub-issues split into units of work (unitsIn), as their
   * references; `claimed` as for build. */
  function units(item, all, { repo, claimed = null }) {
    return unitsIn(read(item, all, repo, { claimed })).map((u) => u.map(ref));
  }

  /** Whether `tree`'s item can be planned as one piece of work, { can, why, units }: when
   * it has no open sub-issues, or they are one unit; otherwise `why` says why not, and
   * `units` gives the units (as tree nodes). */
  function planning(tree) {
    const open = tree.root.children.filter((c) => c.open);
    if (!open.length) return { can: true, why: null, units: [] };
    const found = unitsIn(tree);
    if (!found.length) {
      const plans = [...new Set(open.map((c) => c.claim?.plan).filter((p) => p != null))];
      const who = plans.length === 1 ? `Plan ${plans[0]} covers` : plans.length ? `Plans ${and(plans)} cover` : "Plans cover";
      return { can: false, why: `${who} all its open sub-issues: nothing is left to plan.`, units: [] };
    }
    if (found.length === 1) return { can: true, why: null, units: found };
    const count = found.flat().length;
    const subs = `${count} open sub-issues${count < open.length ? " that no plan has" : ""}`;
    return {
      can: false,
      why: count === found.length
        ? `Its ${subs} are separate pieces of work: plan each one.`
        : `Its ${subs} are ${found.length} separate pieces of work: plan each one.`,
      units: found,
    };
  }

  /** `item`'s tree as Board items reads it: the item and its sub-issues (to MAX_LEVELS
   * levels, each once), each with its reference and number, title, URL, whether it is open, its status
   * on the board, its labels, when it was opened and how many of its sub-issues are closed
   * (`sub_issues`, each its own as the tracker read it, else from its item on the board) and what it
   * needs (with each need's state), how many of its sub-issues
   * aren't shown (`below`: because they are under the third level) and how many of those
   * are closed. Each says what plan has it (`claim`, from `claimed` as claims gives it, with
   * its words), and, for an open issue of the tracker's repository that no plan has (nor one
   * above it), what Plan it can do (`plan`): { item, can, why, units } with the item to plan
   * it on its own (planning), and its units of work as lists of its sub-issues' keys.
   * `visible` says what of it shows. */
  function shown(item, all, repo, claimed = null) {
    const tree = read(item, all, repo, { claimed });
    const view = (n, under) => {
      const held = under || Boolean(n.claim?.held);
      let plan = null;
      if (n.open && !n.repo && !held) {
        const own = itemOf(tree, n);
        const made = planning(n.parent ? read(own, all, repo, { claimed }) : tree);
        plan = { item: own, ...made, units: made.units.map((u) => u.map((k) => k.key)) };
      }
      return {
        key: n.key, ref: ref(n), number: n.number, title: n.title, url: n.url, open: n.open, status: n.status,
        labels: n.raw.labels ?? tree.board.get(n.key)?.labels ?? [],
        created: n.raw.created ?? tree.board.get(n.key)?.created ?? null,
        sub_issues: n.raw.sub_issues ?? tree.board.get(n.key)?.sub_issues ?? null,
        needs: n.needs.map((need) => ({
          ref: ref({ repo: tree.own(need.repo), number: need.number }), state: needState(tree, need),
        })),
        claim: n.claim ? { ...n.claim, words: claimWords(n.claim) } : null,
        plan,
        children: n.children.map((c) => view(c, held)), more: n.more, moreClosed: Math.min(n.moreClosed, n.more),
        below: n.depth >= MAX_LEVELS,
      };
    };
    return view(tree.root, false);
  }

  /** Whether `text` has what the filter `query` says (any case); any text does for none. */
  function matches(text, query) {
    const q = (query ?? "").trim().toLowerCase();
    return !q || text.toLowerCase().includes(q);
  }

  /** Whether the filter `query` keeps issue `n` (shown's, or a board item): its reference and
   * title (`name`), or one of its labels, has what it says. */
  function keeps(n, name, query) {
    return matches(name, query) || (n.labels ?? []).some((l) => matches(l, query));
  }

  /** What Board items shows of `view` (shown): its sub-issues, with `closed` the closed ones
   * too, else only the open ones and a closed one with an open one under it (to keep the
   * tree's shape); with a filter `query` the item doesn't match, only the sub-issues whose
   * reference, title or a label match and those above them. { tree, hidden, open, rows,
   * matches }:
   * the tree, each node with `unread` (how many of its sub-issues aren't shown, closed ones
   * left out unless `closed`; none while filtering); how many closed sub-issues it hides
   * (none said while the filter cuts the tree); how many open ones and issues it shows; and
   * whether the item or one of them matches. */
  function visible(view, { closed = false, query = "" } = {}) {
    let hidden = 0;
    const keep = (n) => {
      const children = n.children.map(keep).filter(Boolean);
      if (!closed) hidden += n.moreClosed;
      const node = { ...n, children, unread: closed ? n.more : n.more - n.moreClosed };
      if (closed || n.open || children.length || n === view) return node;
      hidden += 1;
      return null;
    };
    let tree = keep(view);
    const own = keeps(view, `${view.ref} ${view.title}`, query);
    if (!own) {
      const filter = (n) => {
        const children = n.children.map(filter).filter(Boolean);
        return children.length || keeps(n, `${n.ref} ${n.title}`, query) ? { ...n, children, unread: 0 } : null;
      };
      tree = { ...tree, children: tree.children.map(filter).filter(Boolean), unread: 0 };
    }
    let open = 0;
    let rows = 0;
    const count = (n) => n.children.forEach((c) => {
      rows += 1;
      if (c.open) open += 1;
      count(c);
    });
    count(tree);
    return { tree, hidden: own ? hidden : 0, open, rows, matches: own || tree.children.length > 0 };
  }

  /** What `needs` (as `shown` gives them) says on Board items: "needs #830 and #12", the
   * open ones only (or those GitHub didn't say the state of); "" for none. */
  function needsWords(needs) {
    const open = needs.filter((n) => !n.state || n.state === "open");
    return open.length ? `needs ${and(open.map((n) => n.ref))}` : "";
  }

  /** `item`'s tree and what each of its issues needs, as text for the model that drafts a
   * plan for it (Draft with a model…), with what plan has an issue (`claimed` as for build)
   * and what Plan it would make of it. */
  function outline(item, all, { repo, claimed = null }) {
    const tree = read(item, all, repo, { claimed });
    const stateOf = (need) => needState(tree, need);
    const lines = tree.order.slice(0, MAX_OUTLINE).map((n) => {
      const title = n.title.length > MAX_TITLE ? `${n.title.slice(0, MAX_TITLE - 1)}…` : n.title;
      const needs = n.needs.map((need) => {
        const state = stateOf(need);
        return `${ref({ repo: tree.own(need.repo), number: need.number })}${state ? ` (${state})` : ""}`;
      });
      const more = n.more ? `; ${plural(n.more, "more sub-issue")} not listed` : "";
      const has = n.claim ? `; ${claimWords(n.claim).text}` : "";
      return `${n.depth ? `${"  ".repeat(n.depth - 1)}- ` : ""}${ref(n)} ${title} (${n.open ? "open" : "closed"}${more}${has})`
        + (needs.length ? `, needs ${and(needs)}` : "");
    });
    if (tree.order.length > MAX_OUTLINE) lines.push(`… and ${plural(tree.order.length - MAX_OUTLINE, "more issue")}`);
    const built = build(item, all, repo, { claimed });
    lines.push("");
    if (built.error) lines.push(built.error);
    else lines.push(`Plan it would make ${plural(built.steps.length, "step")}: ${built.notes.join(". ")}.`);
    return lines.join("\n");
  }

  return { MAX_LEVELS, MAX_STEPS, plan, outline, shown, visible, matches, keeps, needsWords, claims, units };
})();
