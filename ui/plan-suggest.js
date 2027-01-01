// Suggestions as a plan is typed (issue #884), in the composer's Plan mode and the plan
// editor's Text view: after @ or # where a step's who-runs-it goes, the peers, their
// folders, @me, @workiq and the squads; after # in issue= or track:, the issues of the plans
// in Tasks; after a known option's =, its values (checks, skills, models, MCP servers,
// efforts); in after and apply=, the plan's steps. ui/plan-text.js typingAt says what is
// typed at the caret; the page gives what to suggest for each kind of part (`sources`, by
// typingAt's `what`), from what it knows. The plan's own words come from plan-text.js
// GRAMMAR (issue #926): option keys in a step's options (only those its kind takes), header
// lines and a new step at the start of a line, and step kinds before who runs a step, each
// with what it means; these open by themselves once a letter is typed, and Ctrl+Space
// opens the list at the caret anywhere.
// The chat composer suggests with the same list (on's `prose`): after @ the peers and this
// agent, after # the squads and the issues, wherever a word starts (plan-text.js mentionAt).
// The text box stays the browser's own and is the combobox (ARIA combobox pattern): the
// list is its listbox, the active choice its aria-activedescendant. Up and Down move, Enter
// or Tab inserts (and does nothing else while the list is open), Esc closes; keys are left
// alone while an IME is composing. A choice is typed in with the browser's own editing, so
// the box's undo takes it back.
const planSuggest = (() => {
  // At most this many choices show; typing more narrows them.
  const MAX = 50;
  // The key that opens the list at the caret, as aria-keyshortcuts names it.
  const CTRL_SPACE = "Control+Space";
  // Who can run each kind of step (src/plan.rs): a task runs on a peer, in its data folder
  // or a folder it shares, on a squad or on Microsoft 365 (@workiq); a sign-off is a
  // person's (@me or @peer); a team step goes to a lead's folder or a squad; a pull request
  // step opens from a folder; online, pause and offline steps control a peer.
  const TARGETS = {
    task: ["peer", "folder", "squad", "squad-folder", "workiq"],
    approve: ["me", "peer"],
    team: ["folder", "squad", "squad-folder"],
    pr: ["folder", "squad-folder"],
    online: ["peer"],
    pause: ["peer"],
    offline: ["peer"],
  };
  // Whether a choice fits what is typed, by typingAt's `what` (beyond its text).
  const FITS = {
    target: (choice, typing) => (TARGETS[typing.kind ?? "task"] ?? TARGETS.task).includes(choice.type),
  };
  // What is typed right after a choice, by typingAt's `what`: a space where the line goes
  // on with something else (options after a target, after issue=, a one-value option or
  // apply=); nothing in a list (a comma may follow) or at the end of track:.
  const AFTER = {
    target: () => " ",
    issue: (typing) => (typing.key === "issue" ? " " : ""),
    value: (typing) => (typing.listed ? "" : " "),
    step: (typing) => (typing.key === "apply" ? " " : ""),
    // In a message, a space, unless punctuation follows ("@alice," stays so).
    mention: (typing) => (/^\S/.test(typing.next ?? "") ? "" : " "),
    // key= is followed by its value.
    key: () => "",
    kind: () => " ",
    line: () => " ",
  };
  // What the list is of, for screen readers, by typingAt's `what`.
  const ABOUT = {
    target: () => "who runs the step",
    issue: () => "the issue",
    value: (typing) => `the values of ${typing.key}=`,
    step: (typing) => (typing.key === "apply" ? "the step whose work it starts from" : "the steps it waits for"),
    mention: (typing) => (typing.typed.startsWith("@") ? "the peer or agent to mention" : "the squad or issue to mention"),
    key: () => "the options this step takes",
    line: () => "what a plan line starts with",
    kind: () => "the kind of step",
  };
  // Parts the list opens on by itself only once a letter of them is typed (a space after
  // who runs a step, or a new line, doesn't open it); Ctrl+Space opens it anywhere.
  const QUIET = new Set(["key", "line", "kind"]);
  // The option keys in the order they are offered: the most used first. Aliases (skills=,
  // claim=, reviewer=) aren't offered: their option is.
  const KEY_ORDER = [
    "verify", "claims", "skill", "mcp", "model", "effort", "attempts", "timeout", "issue", "apply", "base",
    "context", "save", "agent", "workiq", "os", "access", "expect", "levels", "changes", "delegate", "reviewers", "approvers", "labels", "update", "comments",
    "ci", "tell", "draft", "merge", "move-after", "pin",
  ];
  // The header lines in the order they are offered; claim: and wait: may be given more than
  // once, the others once, and kind:, about:, model:, effort: and context: only before the
  // claims and steps.
  const HEADER_ORDER = ["claim", "track", "kind", "about", "model", "effort", "context", "tracker", "retro", "resume", "delegate", "checks", "wait"];
  const REPEATED_HEADERS = new Set(["claim", "wait"]);
  const EARLY_HEADERS = new Set(["kind", "about", "model", "effort", "context"]);

  /// Who can run a plan's step, as choices for the suggestions after @ and #, from what the
  /// page knows (`known`): each peer (connected ones first, from `peers`, then the others on your
  /// allowlist, `trusted`),
  /// with whether it is online, each folder a connected one shares with you
  /// (@peer:folder), @workiq and @me, and the squads (`squads`; the page's squadTargets
  /// adds #any's folders) with how many of their members are online. `folderLabel` names a
  /// folder; `notice` says a connected peer's availability when it isn't plainly online
  /// (offline at your request, going offline when idle). Each choice is {value, type,
  /// online, detail}, type one of me, peer, folder, squad, squad-folder or workiq; a peer's
  /// also says its availability alone, `status`.
  function targetChoices(known = {}, helpers = {}) {
    const [peers, trusted, squads] = [known.peers ?? [], known.trusted ?? [], known.squads ?? []];
    const { squadTargets = null, folderLabel = (s) => s.name, notice = () => null } = helpers;
    const connected = new Map(peers.map((p) => [p.name, p]));
    const people = [...peers, ...trusted.filter((t) => !connected.has(t.name))];
    const byPeer = people.map((p) => {
      const peer = connected.get(p.name);
      const online = Boolean(peer) && !peer.availability?.standby;
      const said = (peer && notice(peer.availability)) || (online ? "online" : "offline");
      // A peer you show by another name says it, and typing that name finds it: its real name
      // goes in the plan (#1890).
      const shownAs = (peer ?? p).shown_as;
      const shown = shownAs ? `shown here as ${shownAs} · ` : "";
      return [
        {
          value: `@${p.name}`, type: "peer", online, status: said, ...(shownAs ? { search: shownAs } : {}),
          detail: `${shown}${peer ? said : `${said}: its folders show when it connects`}`,
        },
        ...(peer?.shares ?? []).filter((s) => s.name !== "data").map((s) => ({
          value: `@${p.name}:${s.name}`, type: "folder", online, detail: `${said} · folder ${folderLabel(s)}`,
        })),
      ];
    });
    // Online peers first, each with its folders; the order they came in otherwise.
    const ordered = [...byPeer.filter((b) => b[0].online), ...byPeer.filter((b) => !b[0].online)].flat();
    const workers = peers.filter((p) => p.capabilities?.length);
    const squadList = typeof squadTargets === "function" ? squadTargets(squads, workers)
      : squads.map((q) => [`#${q.name}`, ""]);
    const squadChoices = squadList.map(([value, label]) => {
      const q = squads.find((s) => s.name === value.slice(1).split(":")[0]);
      const members = q?.members ?? [];
      const up = members.filter((m) => m.online).length;
      const about = label.startsWith(`${value}: `) ? label.slice(value.length + 2) : label;
      return {
        value, type: value.includes(":") ? "squad-folder" : "squad", online: up > 0,
        detail: [`${up}/${members.length} online`, about].filter(Boolean).join(" · "),
      };
    });
    return [
      ...ordered,
      { value: "@workiq", type: "workiq", online: null, detail: "Microsoft 365 (Work IQ): its answer is context, never proof" },
      { value: "@me", type: "me", online: null, detail: "you, in this UI: your sign-off" },
      ...squadChoices,
    ];
  }

  /// What to suggest for `typing` (plan-text.js typingAt) in plan `text`, from `sources`
  /// (by its `what`, each a function of `typing` and `text` that gives choices {value,
  /// detail?, keys?, search?, ...}): those that fit what is typed so far (its first
  /// character, @ or #, too), case aside. First those it starts (the one typed exactly
  /// first); then those with it inside. A choice with `keys` (the ways it is written: an
  /// issue's #N and owner/repo#N) fits only from their start, or by words typed in its
  /// `search` (an issue's title). None when the only one is already typed in full (`word`:
  /// the whole part the choice would replace).
  function choices(typing, sources, word = typing?.typed, text = "") {
    const source = typing && sources?.[typing.what];
    if (typeof source !== "function") return [];
    const typed = typing.typed.toLowerCase();
    const fits = FITS[typing.what] ?? (() => true);
    const all = (source(typing, text) ?? []).filter((c) => fits(c, typing));
    const sigil = /^[@#]/.test(typed) ? typed[0] : "";
    const rest = typed.slice(sigil.length);
    const starting = [];
    const inside = [];
    for (const c of all) {
      const keys = (c.keys ?? [c.value]).map((k) => k.toLowerCase()).filter((k) => !sigil || k.startsWith(sigil));
      if (!keys.length) continue;
      if (keys.some((k) => k.startsWith(typed))) starting.push(c);
      else if (rest && ((!c.keys && keys.some((k) => k.slice(sigil.length).includes(rest)))
        || (/\D/.test(rest) && c.search?.toLowerCase().includes(rest)))) inside.push(c);
    }
    const exact = starting.findIndex((c) => c.value.toLowerCase() === typed);
    if (exact > 0) starting.unshift(...starting.splice(exact, 1));
    const found = [...starting, ...inside];
    if (found.length === 1 && found[0].value === word) return [];
    return found.slice(0, MAX);
  }

  /// `text` in one line, cut to `max` characters with an ellipsis.
  const oneLine = (text, max = 80) => {
    const line = String(text ?? "").split("\n").map((l) => l.trim()).find(Boolean) ?? "";
    return line.length > max ? `${line.slice(0, max - 1)}…` : line;
  };

  // An issue's URL on GitHub: its repository and number.
  const ISSUE_URL = /^https?:\/\/[^/]+\/([^/]+\/[^/]+)\/issues\/(\d+)/;

  /// The issues the page knows, as choices after # in issue= or track:: those of the plans
  /// in Tasks (`known.tasks`), the newest plan first, each plan's issue then its steps'.
  /// Each has its title: GitHub's when the page looked the issue up (`titles`, by URL:
  /// {title, open}), else what the tracker titles it (src/tracker.rs): a plan's issue, its
  /// run's title (`known.runs`), a step's, the step's text (a sign-off's "Sign-off: …", a
  /// pull request's "Pull request: …"). One in the plan's repository (`repo`) is #N, one in
  /// another owner/repo#N; both can be typed, and words of its title find it.
  function issueChoices(known = {}, helpers = {}) {
    const { repo = null, titles = new Map() } = helpers;
    const tasks = known.tasks ?? [];
    const runs = known.runs ?? [];
    const plans = [...new Set(tasks.filter((t) => t.plan != null && (t.issue || t.plan_issue)).map((t) => t.plan))].reverse();
    const seen = new Set();
    const out = [];
    const add = (ref, title, about) => {
      const at = ISSUE_URL.exec(ref?.url ?? "");
      if (!at || seen.has(ref.url)) return;
      seen.add(ref.url);
      const [, where, number] = at;
      const ours = repo && where.toLowerCase() === repo.toLowerCase();
      const looked = titles.get(ref.url);
      const name = looked?.title || title;
      out.push({
        value: ours ? `#${number}` : `${where}#${number}`,
        keys: [`${where}#${number}`, `#${number}`],
        number: Number(number),
        repo: where,
        search: name ?? "",
        detail: [name, about, looked && looked.open === false ? "closed" : null, ours ? null : `in ${where}`]
          .filter(Boolean).join(" · "),
      });
    };
    for (const plan of plans) {
      const steps = tasks.filter((t) => t.plan === plan);
      const run = steps.find((t) => t.run)?.run;
      const planIssue = steps.find((t) => t.plan_issue)?.plan_issue;
      add(planIssue, runs.find((r) => r.id === run)?.title || null,
        `the plan's issue: steps ${steps.map((t) => t.step).filter(Boolean).join(", ")}`);
      for (const t of steps) {
        const said = oneLine(t.prompt ?? t.title);
        const title = t.approval ? `Sign-off: ${said}` : t.pull_request ? (said ? `Pull request: ${said}` : "Pull request") : said;
        add(t.issue, title, t.step ? `step ${t.step}'s issue` : null);
      }
    }
    return out;
  }

  /// What a message suggests after @ and # (mentionAt's "mention"), from the plan's choices
  /// (`targets`, targetChoices; `issues`, issueChoices): after @ the peers, online first, and
  /// this agent (`me`, its name), the names a message shows as chips, each saying whether it
  /// is online and whether it is a digital worker (`worker`, by name); after # the squads,
  /// then the issues. Not folders, @workiq or @me: a message mentions agents, not where or
  /// how a step runs.
  function messageChoices(targets = [], issues = [], { me = null, worker = () => false, people = [] } = {}) {
    const peers = (targets ?? []).filter((c) => c.type === "peer").map((c) => ({
      value: c.value, type: "peer", online: c.online,
      detail: [c.status ?? c.detail, worker(c.value.slice(1)) ? "digital worker" : null].filter(Boolean).join(" · "),
    }));
    const self = me && !peers.some((c) => c.value === `@${me}`)
      ? [{ value: `@${me}`, type: "me", online: true, detail: "this agent" }] : [];
    const squads = (targets ?? []).filter((c) => c.type === "squad");
    const directory = [];
    for (const { name, title, address } of people) {
      if (typeof name !== "string" || typeof address !== "string" || (title != null && typeof title !== "string")) continue;
      const label = name.replace(/[@#<>]/g, "").replace(/\s+/g, " ").trim();
      if (!label || /[\[\]`\\:*_]/.test(label) || /\p{Cf}/u.test(name + (title ?? ""))) continue;
      if (!/^[\p{L}\p{N}._%+'-]+@[\p{L}\p{N}._%+'-]+\.[\p{L}\p{N}-]+$/u.test(address)) continue;
      directory.push({
        type: "person", label, address, value: `${label} <${address}>`,
        keys: [`@${label}`, `@${address}`], search: label,
        detail: [title, address].filter(Boolean).join(" · "),
      });
    }
    return [...peers, ...self, ...directory, ...squads, ...(issues ?? [])];
  }

  /// The step on the line of plan `text` at `pos`, as planText.parseStep reads it.
  function stepAt(text, pos) {
    const start = text.lastIndexOf("\n", pos - 1) + 1;
    const end = text.indexOf("\n", pos);
    return planText.parseStep(text.slice(start, end < 0 ? text.length : end));
  }

  /// The values of the option being typed (`typing`, typingAt's value) in plan `text`, for
  /// the step on its line, from what the page knows: verify= the checks and mcp= the MCP
  /// servers of the folder the step runs in (helpers.folder of its @peer:folder or
  /// #squad:folder, as the plan builder finds it), skill= and skills= your skills
  /// (`known.skills`), model= the models the step's peers let it pick (helpers.agents of its
  /// target and provider, models.js modelMenu), and effort= the reasoning levels they allow
  /// that the step's model (else the plan's model:) supports, all of them while its peers
  /// are unknown. Without those the list has already; none for other options.
  function valueChoices(typing, text = "", known = {}, helpers = {}) {
    const { folder = () => null, agents = () => [] } = helpers;
    const step = stepAt(text, typing.from);
    const target = step.target;
    // @me signs off and @workiq asks Microsoft 365: neither runs in a folder or picks a model.
    const runs = Boolean(target) && target !== "@me" && !planText.isWorkiq(target);
    const menu = () => {
      const provider = step.using ?? "copilot";
      const peers = runs ? agents(target, provider) ?? [] : [];
      return peers.length && typeof modelMenu === "function" ? modelMenu(peers, provider) : null;
    };
    let out = [];
    if (typing.option === "verify" || typing.option === "mcp") {
      const f = runs ? folder(target) : null;
      out = typing.option === "verify"
        ? (f?.checks ?? []).map((c) => ({ value: c, detail: `a check ${target} runs after the step: it must pass` }))
        : (f?.mcp ?? []).map((m) => ({ value: m, detail: f.about?.[m] || `an MCP server ${target} offers` }));
    } else if (typing.option === "skill") {
      out = (known.skills ?? []).map((s) => ({ value: s.name, detail: s.description || "one of your skills" }));
    } else if (typing.option === "model" && runs) {
      const m = menu();
      const range = (efforts) => (typeof effortRange === "function" ? effortRange(efforts) : null);
      out = (m?.models ?? []).map((x) => ({
        value: x.id,
        detail: [x.name !== x.id ? x.name : null, x.vendor,
          m.defaultModel && x.id.toLowerCase() === m.defaultModel.toLowerCase() ? "its default" : null,
          range(x.efforts) ? `reasoning ${range(x.efforts)}` : null].filter(Boolean).join(" · "),
      }));
    } else if (typing.option === "effort" && (runs || !target)) {
      const m = menu();
      const model = planText.valuesOf(step, "model")[0] ?? planText.modelsOf(text).model ?? null;
      const pick = m && typeof effortChoices === "function" ? effortChoices(m, model) : null;
      const levels = pick?.levels ?? (typeof EFFORTS === "undefined" ? [] : EFFORTS);
      out = levels.map((e) => ({ value: e, detail: e === pick?.fitted ? "how hard it reasons: its default" : "how hard it reasons" }));
    }
    const listed = new Set(typing.listed ?? []);
    return out.filter((c) => !listed.has(c.value));
  }

  /// The plan's steps, as choices in after (`typing`, typingAt's step) or apply=, in plan
  /// `text`: after, the others, but not those the list has already; apply=, the steps with
  /// work to start from (not a sign-off, a pull request or an availability step) that this
  /// one runs after (src/plan.rs), or, for a @workiq step, that run before it and can
  /// propose Microsoft 365 changes (not another apply= either). Each says who runs it and
  /// what it does.
  function stepChoices(typing, text = "") {
    const named = new Set(planText.stepIds(text));
    const steps = planText.parsePlan(text).steps.filter((s, i, all) => named.has(s.id) && all.findIndex((o) => o.id === s.id) === i);
    const byId = new Map(steps.map((s) => [s.id, s]));
    const own = byId.get(typing.step);
    const worked = (id) => byId.has(id) && !byId.get(id).approve && !byId.get(id).pr && !byId.get(id).availability;
    let ids;
    if (typing.key !== "apply") {
      const listed = new Set(typing.listed ?? []);
      ids = steps.map((s) => s.id).filter((id) => id !== typing.step && !listed.has(id));
    } else if (own && planText.isWorkiq(own.target)) {
      const before = new Set();
      const walk = (s) => (s?.after ?? []).filter((id) => !before.has(id)).forEach((id) => { before.add(id); walk(byId.get(id)); });
      walk(own);
      ids = steps.filter((s) => before.has(s.id) && worked(s.id) && !planText.valuesOf(s, "apply").length).map((s) => s.id);
    } else {
      ids = (own?.after ?? []).filter(worked);
    }
    return ids.map((id) => {
      const s = byId.get(id);
      const what = oneLine(s.todo, 60);
      const who = s.approve ? `sign-off by ${s.target ?? "someone"}` : s.pr ? `pull request from ${s.target ?? "a folder"}`
        : s.availability ? `${s.availability} ${s.target ?? ""}`.trim() : s.target ?? "no one yet";
      return { value: id, detail: [who, what].filter(Boolean).join(": ") };
    });
  }

  // ---------- the plan's own words: option keys, header lines, step kinds ----------
  // Other ways to write an option (skills= is skill=): only the option is offered.
  const ALIASES = { skills: "skill", claim: "claims", reviewer: "reviewers" };
  const meanings = () => planText.GRAMMAR.meanings ?? { headers: {}, options: {}, kinds: {}, words: {} };
  // A step that only reads (access=read) takes none of these, and a step with one of them
  // doesn't take access=: the plan check refuses them together.
  const NOT_WITH_ACCESS = ["verify", "force", "attempts", "apply", "base", "mcp"];
  const clashes = (k, has) => (k === "access" ? NOT_WITH_ACCESS.some((o) => has.has(o)) : NOT_WITH_ACCESS.includes(k) && has.has("access"));

  /// The option keys the step being typed (`typing`, typingAt's key) in plan `text` takes,
  /// as choices: `key=`, each with what it means, not those it has already. Choosing one
  /// opens its values.
  function keyChoices(typing, text = "") {
    const step = stepAt(text, typing.from);
    const has = new Set(step.options.map((o) => o.slice(0, o.indexOf("="))).map((k) => ALIASES[k] ?? k));
    const all = planText.GRAMMAR.options;
    const keys = [...KEY_ORDER.filter((k) => all.includes(k)), ...all.filter((k) => !KEY_ORDER.includes(k) && !(k in ALIASES))];
    return keys.filter((k) => planText.takesOption(step, k) && !has.has(k) && !clashes(k, has)).map((k) => ({
      value: `${k}=`, keys: [`${k}=`], detail: meanings().options[k], reopen: true,
    }));
  }

  /// What a line of plan `text` can start with (`typing`, typingAt's line), as choices: a
  /// new step (its name: the first free stepN), then the header lines with what each
  /// means, but not one the plan has that it takes once, nor, below a claim or step, one
  /// that goes before them.
  function lineChoices(typing, text = "") {
    const start = text.lastIndexOf("\n", typing.from - 1) + 1;
    const end = text.indexOf("\n", typing.from);
    const above = text.slice(0, start);
    const others = above + (end < 0 ? "" : text.slice(end + 1));
    const kinds = planText.lineKinds(others).map((l) => l.kind);
    const body = planText.lineKinds(above.slice(0, -1)).some((l) => l.kind === "claim" || l.kind === "step");
    const ids = new Set(planText.stepIds(others));
    let n = ids.size + 1;
    while (ids.has(`step${n}`)) n++;
    const headers = HEADER_ORDER.filter((h) => planText.GRAMMAR.headers.includes(h)
      && (REPEATED_HEADERS.has(h) || !kinds.includes(h)) && !(body && EARLY_HEADERS.has(h)));
    return [
      { value: `step${n}`, keys: [`step${n}`], detail: "a new step: its name, then who runs it, its options and what to do" },
      ...headers.map((h) => ({ value: `${h}:`, keys: [`${h}:`], detail: meanings().headers[h] })),
    ];
  }

  /// The kinds a step can be (`typing`, typingAt's kind), as choices with what each means;
  /// first after, where it can go (choosing it opens the plan's steps).
  function kindChoices(typing) {
    const said = meanings();
    return [
      ...(typing.after ? [{ value: "after", keys: ["after"], detail: said.words.after, reopen: true }] : []),
      ...planText.GRAMMAR.kinds.map((k) => ({ value: k, keys: [k], detail: said.kinds[k] })),
    ];
  }
  // What the box suggests from the plan's own words, whatever the page gives.
  const BUILT_IN = { key: keyChoices, line: lineChoices, kind: kindChoices };

  // ---------- the list under the caret ----------
  const boxes = new WeakMap();
  // What a hidden copy of the box takes from it, so a character there is where it is in the box.
  const MIRRORED = [
    "boxSizing", "fontFamily", "fontSize", "fontWeight", "fontStyle", "fontVariant", "fontStretch",
    "lineHeight", "letterSpacing", "wordSpacing", "tabSize", "textIndent", "textTransform",
    "whiteSpace", "wordBreak", "overflowWrap", "direction", "paddingTop", "paddingRight",
    "paddingBottom", "paddingLeft", "borderTopWidth", "borderRightWidth", "borderBottomWidth",
    "borderLeftWidth",
  ];

  const make = (tag, cls, more = {}) => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    for (const [k, v] of Object.entries(more)) node.setAttribute(k, v);
    return node;
  };

  function close(c) {
    c.directory?.cancel?.();
    c.directory = null;
    c.asked = false;
    if (c.status.textContent) c.status.textContent = "";
    if (!c.open && c.list.hidden) return;
    c.open = false;
    c.items = [];
    c.options = [];
    c.active = -1;
    c.typing = null;
    c.list.hidden = true;
    c.list.replaceChildren();
    c.input.setAttribute("aria-expanded", "false");
    c.input.removeAttribute("aria-activedescendant");
  }

  /// Runs `work` for box `c`; if it fails, the box stays a plain text box from then on.
  function guard(c, work) {
    try {
      return work();
    } catch (e) {
      c.failed = true;
      try {
        off(c);
      } catch {
        c.list.hidden = true;
      }
      console.warn("The plan's suggestions are off for this text box:", e);
      return false;
    }
  }

  /// The combobox's ARIA, on while the box suggests.
  function off(c) {
    c.on = false;
    close(c);
    c.list.hidden = true;
    for (const name of ["role", "aria-autocomplete", "aria-haspopup", "aria-expanded", "aria-controls", "aria-activedescendant"]) {
      c.input.removeAttribute(name);
    }
    shortcut(c.input, false);
  }

  function setActive(c, i, scroll = true) {
    c.active = i;
    c.options.forEach((option, k) => {
      option.setAttribute("aria-selected", k === i ? "true" : "false");
      option.classList.toggle("active", k === i);
    });
    const option = c.options[i];
    if (!option) return;
    c.input.setAttribute("aria-activedescendant", option.id);
    if (scroll) option.scrollIntoView?.({ block: "nearest" });
  }

  /// Where the character at `pos` is in the box's parent (its line's top, left) and the
  /// height of a line: from a hidden copy of the box, wrapped as the box is.
  function caretPoint(c, pos) {
    const { input } = c;
    const style = getComputedStyle(input);
    const mirror = c.mirror ?? (c.mirror = make("div", "ps-mirror", { "aria-hidden": "true" }));
    if (!mirror.parentNode) input.parentNode.append(mirror);
    for (const p of MIRRORED) mirror.style[p] = style[p];
    const px = (v) => parseFloat(v) || 0;
    const bar = input.offsetWidth - input.clientWidth - px(style.borderLeftWidth) - px(style.borderRightWidth);
    mirror.style.paddingRight = `${px(style.paddingRight) + Math.max(0, bar)}px`;
    mirror.style.width = `${input.offsetWidth}px`;
    const mark = make("span");
    mark.textContent = input.value.slice(pos) || ".";
    mirror.replaceChildren(document.createTextNode(input.value.slice(0, pos)), mark);
    const line = px(style.lineHeight) || px(style.fontSize) * 1.4 || 20;
    const top = input.offsetTop + mark.offsetTop - input.scrollTop;
    const left = input.offsetLeft + mark.offsetLeft - input.scrollLeft;
    mirror.replaceChildren();
    return [top, left, line].every(Number.isFinite) ? { top, left, line } : null;
  }

  /// Puts the list under the line the part being typed starts on (above it when there is
  /// no room below in the window), within the box's width; under the box if that fails.
  function place(c) {
    const { input, list } = c;
    let at = null;
    try {
      at = caretPoint(c, c.typing.from);
    } catch {
      at = null;
    }
    const boxTop = input.offsetTop;
    const boxBottom = input.offsetTop + input.offsetHeight;
    let top = at ? Math.min(Math.max(at.top + at.line, boxTop), boxBottom) : boxBottom;
    let left = at ? at.left : input.offsetLeft;
    const width = list.offsetWidth || 0;
    left = Math.max(input.offsetLeft, Math.min(left, input.offsetLeft + input.offsetWidth - width));
    const height = list.offsetHeight || 0;
    const rect = input.getBoundingClientRect?.();
    const room = globalThis.innerHeight;
    if (at && rect && Number.isFinite(room) && rect.top + (top - boxTop) + height > room) {
      top = Math.max(at.top - height, boxTop - height);
    }
    list.style.top = `${Math.round(top)}px`;
    list.style.left = `${Math.round(left)}px`;
  }

  function show(c, typing, items) {
    const keep = c.items[c.active]?.value;
    const was = c.open ? c.items.length : -1;
    c.typing = typing;
    c.items = items;
    c.open = true;
    const { list } = c;
    const people = items.findIndex((item) => item.type === "person");
    c.options = items.map((item, i) => {
      const option = make(people < 0 ? "li" : "div", "ps-option", { role: "option", "aria-selected": "false" });
      option.id = `${list.id}-${i}`;
      const value = make("span", "ps-value");
      value.textContent = item.label ?? item.value;
      option.append(value);
      if (item.detail) {
        const detail = make("span", "ps-detail");
        detail.textContent = item.detail;
        option.append(document.createTextNode(" "), detail);
      }
      // A click picks it; the box keeps the focus.
      option.addEventListener("mousedown", (e) => e.preventDefault());
      option.addEventListener("click", () => guard(c, () => insert(c, i)));
      option.addEventListener("mousemove", () => guard(c, () => c.active !== i && setActive(c, i, false)));
      return option;
    });
    if (people < 0) list.replaceChildren(...c.options);
    else {
      const group = (label, options) => {
        const node = make("li", "ps-group", { role: "group", "aria-label": label });
        const heading = make("div", "ps-heading", { "aria-hidden": "true" });
        heading.textContent = label;
        node.append(heading, ...options);
        return node;
      };
      list.replaceChildren(...(people ? [group("Peers and agents", c.options.slice(0, people))] : []),
        group("People", c.options.slice(people)));
    }
    list.hidden = false;
    c.input.setAttribute("aria-expanded", "true");
    const again = items.findIndex((item) => item.value === keep);
    setActive(c, again >= 0 ? again : 0);
    if (items.length !== was) {
      const n = items.length;
      const about = people === 0 ? "people" : people > 0 ? "peers, agents and people" : ABOUT[typing.what]?.(typing) ?? "what you type";
      c.status.textContent = `${n} suggestion${n === 1 ? "" : "s"} for ${about}: Up and Down to choose, Enter or Tab to insert, Esc to close.`;
    }
    place(c);
  }

  /// Looks again at what is typed at the caret: opens the list if `opening` (something
  /// was typed), else only keeps it up to date or closes it. A QUIET part opens by itself
  /// only once some of it is typed, or when it was `asked` for (Ctrl+Space) and until the
  /// list closes.
  function update(c, opening, asked = false) {
    if (!c.on || (!opening && !c.open && !c.directory)) return;
    const { input } = c;
    if (c.directory && !opening && c.directory.current()) return;
    c.directory?.cancel?.();
    c.directory = null;
    const pos = input.selectionStart;
    const read = c.people?.attendeeAt ?? (c.prose ? planText.mentionAt : planText.typingAt);
    const directoryOn = Boolean(c.prose && c.people?.allowed());
    const typing = pos === input.selectionEnd ? read(input.value, pos, directoryOn) : null;
    const quiet = typing && QUIET.has(typing.what) && !typing.typed && !asked && !c.asked;
    const items = typing && !quiet ? choices(typing, c.sources, input.value.slice(typing.from, typing.to), input.value) : [];
    if (items.length) {
      show(c, typing, items);
      if (asked) c.asked = true;
    } else {
      close(c);
    }
    // A search can outlive the last matching peer, even when there is no list yet.
    if (!opening || !directoryOn || !typing) return;
    const query = typing.what === "attendee" ? typing.typed : typing.typed.startsWith("@") ? typing.typed.slice(1) : "";
    // Each search is a Work IQ call: none for a single letter (as in people.rs).
    if ([...query.trim()].length < 2) return;
    const text = input.value;
    const account = c.people.account?.();
    const directory = {
      current: () => c.directory === directory && document.activeElement === input && input.value === text
        && input.selectionStart === pos && input.selectionEnd === pos && c.people.allowed()
        && c.people.account?.() === account,
    };
    c.directory = directory;
    directory.cancel = c.people.search(query, directory.current, (people, failed) => guard(c, () => {
      if (!directory.current()) return;
      if (typing.what === "attendee") people = people.filter(({ address }) => !/[,;]/.test(address));
      const found = messageChoices([], [], { people }).slice(0, MAX);
      if (found.length) show(c, typing, [...items, ...found]);
      else c.directory = null;
      if (failed) c.status.textContent = "People search is unavailable. Try typing again.";
    }));
  }

  /// Types choice `i` in place of the part being typed, with the browser's own editing
  /// (so undo takes it back), then what follows it (AFTER: a space after a target, unless
  /// one is there: the caret goes past it) and the typing's `tail` (the caret stays before
  /// it). A choice that `reopen`s shows what goes next (key=: its values).
  function insert(c, i) {
    const choice = c.items[i];
    const { typing, input } = c;
    if (!choice || !typing) return;
    if (choice.type === "person") {
      if (!c.directory?.current()) return close(c);
      c.people.pick?.(choice);
    }
    const text = typing.what === "attendee" ? choice.address : choice.insert ?? choice.value;
    const then = choice.then ?? AFTER[typing.what]?.(typing) ?? "";
    const tail = typing.tail ?? "";
    const next = input.value.slice(typing.to, typing.to + then.length);
    const typed = (then && next === then ? text : text + then) + tail;
    close(c);
    c.inserting = true;
    try {
      input.focus();
      input.setSelectionRange(typing.from, typing.to);
      const before = input.value;
      const edited = typeof document.execCommand === "function" && document.execCommand("insertText", false, typed);
      const want = before.slice(0, typing.from) + typed + before.slice(typing.to);
      if (!edited || input.value !== want) {
        // Without the browser's editing (old browsers): the text all the same.
        input.value = before;
        input.setRangeText(typed, typing.from, typing.to, "end");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      }
      const caret = typing.from + text.length + then.length;
      input.setSelectionRange(caret, caret);
    } finally {
      c.inserting = false;
    }
    if (choice.reopen) update(c, true);
  }

  /// Whether `e` is Ctrl+Space, which opens the list at the caret.
  const asks = (e) => e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey && (e.key === " " || e.code === "Space");

  /// The keys of the open list: true if it took the key (nothing else should). Ctrl+Space
  /// opens it, in a plan's box.
  function key(c, e) {
    if (e.isComposing || e.keyCode === 229) return false;
    if (!c.prose && asks(e)) {
      update(c, true, true);
      if (!c.open) c.status.textContent = "No suggestions here.";
      return true;
    }
    if (!c.open) {
      if (c.directory && e.key === "Escape") {
        close(c);
        return true;
      }
      return false;
    }
    const n = c.items.length;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      if (e.altKey) return false;
      setActive(c, (c.active + (e.key === "ArrowDown" ? 1 : -1) + n) % n);
    } else if (e.key === "Enter" || (e.key === "Tab" && !e.shiftKey)) {
      insert(c, Math.max(c.active, 0));
    } else if (e.key === "Escape") {
      close(c);
    } else {
      return false;
    }
    return true;
  }

  function attach(input) {
    const list = make("ul", "ps-list", { role: "listbox", "aria-label": "Suggestions" });
    list.id = `${input.id}-suggestions`;
    list.hidden = true;
    const status = make("p", "visually-hidden", { role: "status", "aria-live": "polite" });
    status.id = `${input.id}-suggestions-status`;
    const c = {
      input, list, status, mirror: null, sources: { ...BUILT_IN }, prose: false, on: false, failed: false, open: false,
      items: [], active: -1, typing: null, inserting: false, asked: false,
    };
    boxes.set(input, c);
    guard(c, () => {
      const host = input.parentNode;
      host.append(list, status);
      host.classList.add("ps-host");
      // Before the box's own key handlers (send, run, close the dialog): the list's keys
      // do only what they do in the list.
      host.addEventListener("keydown", (e) => {
        if (e.target !== input || !c.on || c.failed) return;
        if (guard(c, () => key(c, e))) {
          e.preventDefault();
          e.stopPropagation();
        }
      }, true);
      input.addEventListener("input", (e) => {
        if (!c.inserting && !e.isComposing) guard(c, () => update(c, true));
      });
      input.addEventListener("compositionend", () => guard(c, () => update(c, true)));
      input.addEventListener("keyup", (e) => {
        if (!["ArrowUp", "ArrowDown", "Enter", "Tab", "Escape"].includes(e.key)) guard(c, () => update(c, false));
      });
      input.addEventListener("click", () => guard(c, () => update(c, false)));
      input.addEventListener("blur", () => guard(c, () => close(c)));
      input.addEventListener("scroll", () => guard(c, () => c.open && place(c)));
    });
    return c;
  }

  /// Makes plan text box `input` suggest as it is typed (on), from `sources` (by what is
  /// typed: target, issue, value, step; each a function of typingAt's result and the
  /// box's text giving choices), or not (off). The plan's own words it suggests itself
  /// (keyChoices, lineChoices, kindChoices, unless `sources` gives its own), and Ctrl+Space
  /// opens the list at the caret. With `prose`, the box holds free text (a
  /// chat message): what is typed is read by mentionAt, so @ and # suggest wherever a word
  /// starts, from sources.mention. With people.attendeeAt, suggest only people for the
  /// current name and insert only the address. Never throws: a box whose suggestions fail stays a plain
  /// text box.
  function on(input, yes, sources, { prose, people } = {}) {
    if (!input || typeof planText === "undefined") return;
    let c = boxes.get(input);
    if (!c && yes) {
      try {
        c = attach(input);
      } catch (e) {
        console.warn("The plan's suggestions are off for this text box:", e);
        return;
      }
    }
    if (!c || c.failed) return;
    if (sources) c.sources = { ...BUILT_IN, ...sources };
    if (prose !== undefined) c.prose = Boolean(prose);
    if (people) c.people = people;
    if (!yes) {
      if (c.on) guard(c, () => off(c));
      return;
    }
    if (c.on) return;
    c.on = true;
    guard(c, () => {
      input.setAttribute("role", "combobox");
      input.setAttribute("aria-autocomplete", "list");
      input.setAttribute("aria-haspopup", "listbox");
      input.setAttribute("aria-expanded", "false");
      input.setAttribute("aria-controls", c.list.id);
      if (!c.prose) shortcut(input, true);
    });
  }

  function refreshPeople(input) {
    const c = boxes.get(input);
    if (c?.directory) guard(c, () => update(c, false));
  }

  /// Lists Ctrl+Space in the box's aria-keyshortcuts (`yes`) or takes it out, keeping the
  /// box's other shortcuts (its Markdown ones).
  function shortcut(input, yes) {
    const named = (input.getAttribute("aria-keyshortcuts") ?? "").split(/\s+/).filter((k) => k && k !== CTRL_SPACE);
    if (yes) named.push(CTRL_SPACE);
    if (named.length) input.setAttribute("aria-keyshortcuts", named.join(" "));
    else input.removeAttribute("aria-keyshortcuts");
  }

  return {
    on, refreshPeople, choices, targetChoices, issueChoices, messageChoices, valueChoices, stepChoices,
    keyChoices, lineChoices, kindChoices, TARGETS, MAX,
  };
})();
