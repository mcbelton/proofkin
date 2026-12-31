// The plan editor's palette as pure functions of the plan text and the cursor, so it
// is tested without a page (tests/plan_text.test.cjs). A click never pastes raw text:
// each part goes where the plan syntax (src/plan.rs) expects it.
const planText = (() => {
  // Step and claim names: letters, digits, '-', '_' or '.', not starting with '.'.
  const NAME = /^(?!\.)[A-Za-z0-9._-]{1,64}$/;
  // What pin= takes: strict, own, or own with a squad its peer must be in.
  const PIN = /^(?:strict|own(?::(?!\.)[A-Za-z0-9._-]{1,64})?)$/;
  const AVAILABILITY = ["online", "pause", "offline"];
  // Words that start a part of a step line, so never its name.
  const KEYWORDS = new Set(["after", "approve", "team", "pr", "using", ...AVAILABILITY, "now"]);
  const MODEL_HEADERS = ["model", "effort", "context"];
  // What the plan parser (src/plan.rs) takes: its header lines (`key: value`), the kinds a
  // step can be, and the step names it refuses. Its test the_plan_editor_knows_every_header_
  // option_and_step_kind_the_parser_takes checks these and OPTION_KEYS against the parser.
  const HEADERS = ["claim", "tracker", "track", "project", "retro", "resume", "delegate", "checks", "model", "effort", "context", "kind", "about", "wait", "supersedes", "priority"];
  const STEP_KINDS = ["approve", "team", "pr", ...AVAILABILITY];
  const RESERVED = [...AVAILABILITY, "now"];
  // What kind of work a plan is (kind:, src/plan.rs Kind): the label and the issue type
  // its tracked run's issues get (src/tracker.rs).
  const KINDS = [
    { value: "bug", name: "Bug", label: "bug", type: "Bug" },
    { value: "feature", name: "Feature", label: "feature", type: "Feature" },
    { value: "enhancement", name: "Enhancement", label: "enhancement", type: "Feature" },
    { value: "docs", name: "Docs", label: "documentation", type: "Task" },
    { value: "task", name: "Task", label: "task", type: "Task" },
  ];
  // Step options (before what to do), by the option they set. Repeating a list
  // option adds to it; the others take one value.
  const LISTS = new Map([["verify", "verify"], ["force", "force"], ["mcp", "mcp"], ["skill", "skill"], ["skills", "skill"],
    ["context", "context"], ["claims", "claims"], ["claim", "claims"], ["workiq", "workiq"],
    ["reviewers", "reviewers"], ["reviewer", "reviewers"], ["labels", "labels"], ["os", "os"]]);
  const SINGLE = new Set(["attempts", "save", "apply", "agent", "levels", "timeout", "issue", "model", "effort", "changes", "delegate", "base", "update", "comments", "ci", "draft", "merge", "approvers", "move-after", "pin", "access", "expect"]);
  const OPTION_KEYS = new Set([...LISTS.keys(), ...SINGLE]);
  // A sign-off is a person's decision: no checks, retries, patches, saved result, agent, model, effort, system, search, access or expected answer.
  const NOT_IN_SIGNOFF = new Set(["verify", "force", "attempts", "apply", "save", "agent", "levels", "workiq", "model", "effort", "base", "os", "access", "expect"]);
  // A team step is done and proven by the lead's team plan.
  const NOT_IN_TEAM = new Set(["verify", "force", "attempts", "apply", "mcp", "agent", "model", "effort", "base", "os", "access", "expect"]);
  // A step that only reads (access=read) has its model read its folder: nothing it applies, runs or reaches.
  const NOT_WITH_ACCESS = ["verify", "force", "attempts", "apply", "base", "mcp"];
  const IN_PR = new Set(["timeout", "issue", "reviewers", "approvers", "labels", "update", "comments", "ci", "draft", "merge", "delegate"]);
  // A @workiq step asks Microsoft 365 for an answer: context, never proof. Its agent= is a Work IQ
  // agent id; it has no skills, MCP servers, checks, claims, folder, model or search of its own.
  // With apply=STEP it makes the Microsoft 365 changes STEP proposed, once you signed them off.
  const WORKIQ = "@workiq";
  const NOT_IN_WORKIQ = new Set(["verify", "force", "attempts", "mcp", "skill", "claims", "levels", "context", "workiq", "model", "effort", "base", "os", "access", "expect"]);
  /// Whether `target` is Microsoft 365 Copilot (@workiq; with a folder, which it can't have).
  const isWorkiq = (target) => target === WORKIQ || Boolean(target?.startsWith(`${WORKIQ}:`));
  // The options only a pull request step takes.
  const PR_ONLY = new Set(["reviewers", "approvers", "labels", "update", "comments", "ci", "draft", "merge"]);
  // What each word of the lists above means, in one line (src/plan.rs FORMAT says it in
  // full): the suggestions show it beside each choice, and the plan's colors where a part
  // is pointed at or the caret is. The test that keeps the lists equal to the parser's
  // words keeps these too: one for each header, option, step kind and other step word.
  const MEANINGS = {
    headers: {
      claim: "a claim the plan proves: its id, then what must be true",
      tracker: "the repository (owner/repo) or Azure DevOps project (ado:organization/project) the run is tracked in",
      track: "the issue or work item the run works on (#N, ado:organization/project#N), a new one's title, or off",
      project: "the project of several repositories the plan is in: its pull requests merge in its order",
      retro: "retro: off writes no planning lessons after the run",
      resume: "resume: off leaves a stopped run for you, even if a machine stopped it",
      delegate: "delegate: off keeps the plan's sign-offs and declined review comments for people",
      checks: "where checks the pull request's CI also runs go: local, ci or auto (the faster)",
      model: "the model the plan's model steps run, unless a step names its own model=",
      effort: "how hard the plan's model steps reason, unless a step sets its own effort=",
      context: "the context window of the plan's model steps (max or default), unless a step sets one",
      kind: "what kind of work the plan is: bug, feature, enhancement, docs or task",
      about: "the plan's description in Markdown: its first line is its summary",
      wait: "holds the plan until an issue (#N) is completed or a plan (plan N) is done; off: waits for nothing",
      supersedes: "the pull requests (#N, owner/repo#N) the plan takes over: it makes no wait for them",
      priority: "how much the plan's work matters: urgent, high, normal (without it) or low",
    },
    options: {
      verify: "checks run after the step as signed proof of its work",
      force: "checks it runs even when its change touches none of their files (not signed as not affected)",
      mcp: "MCP servers of the folder the step's model may use",
      skill: "skills the step's model follows",
      skills: "the same as skill=: skills the step's model follows",
      context: "knowledge topics for the step's prompt (all: every topic), or its context window (max or default)",
      claims: "the claims the step's checks or sign-off prove",
      claim: "the same as claims=: the claims the step's checks or sign-off prove",
      workiq: "searches Microsoft 365 with Work IQ first and puts what it finds before the task",
      reviewers: "who is asked to review the pull request (none: no one)",
      reviewer: "the same as reviewers=: who is asked to review the pull request",
      approvers: "who approves it: auto or ask (peers first), people, or none",
      labels: "labels the pull request gets when it opens: workflows that run on them run before the merge",
      attempts: "how many times the model tries when checks fail; needs verify=",
      save: "saves the step's verified result as that knowledge topic",
      apply: "starts from the work of an earlier step it runs after (@workiq: makes its changes)",
      agent: "acts as that agent: its instructions first, its skills and MCP servers added",
      levels: "how many levels down the lead's team may hand the work",
      timeout: "the longest the step may run once it starts (30m, 2h, 1d); then it is cancelled",
      issue: "the issue the step works on (#N, owner/repo#N or its address): it gets the issue's text",
      model: "the model the step's task runs (the peer must allow it)",
      effort: "how hard the step's model reasons (the peer must allow it)",
      changes: "how many times the person signing off may ask for changes",
      delegate: "delegate=off keeps this sign-off, or the declined review comments, for people",
      base: "starts from the work of step STEP of an earlier run RUN (base=RUN:STEP)",
      update: "update=off leaves conflicts with the base branch for people to resolve",
      comments: "comments=off leaves review comments to people",
      ci: "ci=off leaves failing checks to people",
      draft: "draft=on opens a draft, marked ready once checks and reviews allow it",
      merge: "merge=owner leaves the merge to the owner; merge=hold holds it until you release it",
      "move-after": "minutes a pinned step waits on its peer before it moves to its squad (or #squad)",
      pin: "strict keeps a pinned step on its peer; own needs it to be your own, own:squad also in that squad",
      os: "systems its runs need (linux, windows, macos): the plan check warns if no member runs one",
      access: "access=read: its member runs its model read-only, with no shell and no writes",
      expect: "what the model's whole answer must match, else the step fails: *word* finds a word anywhere",
    },
    kinds: {
      approve: "a sign-off: a person approves the work so far before the steps after it go on",
      team: "hands the task to a lead, whose own team does it",
      pr: "opens a pull request with the work before it; done once it merges",
      online: "the boss brings a peer online",
      pause: "the boss pauses a peer once it is idle",
      offline: "the boss takes a peer offline once it is idle (now: at once)",
    },
    words: {
      after: "the steps it waits for: it runs once they are done, with their results",
      using: "the provider the step runs with: copilot, claude or codex",
      now: "offline at once: the peer stops the steps it is running",
    },
  };

  // `or` before a pinned step's fallback squad (not a step kind: it only reads so before #squad).
  const FALLBACK_MEANING = "or #squad: where the step goes if it waits on its peer for move-after= minutes";

  /// Whether `step` (as parseStep reads it) takes option `key`: the parser refuses the others.
  function takesOption(step, key) {
    const option = LISTS.get(key) ?? key;
    if (!OPTION_KEYS.has(key) || step.availability) return false;
    // How long a pinned step waits on its peer before it moves to its squad, or that it never does.
    if (option === "move-after") return movesFromPeer(step) && !valuesOf(step, "pin").length;
    if (option === "pin") return movesFromPeer(step) && !step.fallback && !valuesOf(step, "move-after").length;
    if (step.pr) return IN_PR.has(option);
    if (PR_ONLY.has(option)) return false;
    if ((option === "changes" || option === "delegate") && !step.approve) return false;
    if (option === "levels" && !step.team) return false;
    if (step.approve && NOT_IN_SIGNOFF.has(option)) return false;
    if (step.team && NOT_IN_TEAM.has(option)) return false;
    return !(isWorkiq(step.target) && NOT_IN_WORKIQ.has(option));
  }
  /// Whether `step` is pinned to a peer (@peer or @peer:folder, not @me or @workiq), not a sign-off.
  function pinnedToPeer(step) {
    const target = step.target ?? "";
    return /^@[^:]+/.test(target) && target.split(":")[0] !== "@me" && !isWorkiq(target) && !step.approve;
  }
  /// Whether `step` moves to a squad when it waits on its pinned peer (#1943): a model step.
  function movesFromPeer(step) {
    return pinnedToPeer(step) && !step.pr && !step.team;
  }
  // What a step with workiq= searches in Microsoft 365, by source (src/plan.rs WORKIQ_SOURCES).
  const WORKIQ_SOURCES = [
    ["all", "all of your Microsoft 365: mail, meetings, files, Teams messages, people and connectors"],
    ["email", "your mail"],
    ["meetings", "your meetings"],
    ["files", "your files in OneDrive and SharePoint"],
    ["teams", "your Teams chats and channel messages"],
    ["people", "people in your organization (for your own agent and digital workers only)"],
    ["connectors", "what Microsoft Graph connectors bring in from other systems"],
  ];
  /// What a new step does until you say: selected, so typing replaces it (the plan
  /// check refuses to run it as is, see src/plan.rs).
  const TODO = "What to do";
  const ERRORS = {
    squadSignoff: "A sign-off needs a person (@name or @me), not a squad.",
    signoffOption: "A sign-off is a person's decision: it has no checks, retries, patches, saved result, agent, model, reasoning effort, operating system, expected answer or Microsoft 365 search.",
    teamOption: "A team step is done and proven by the lead's team plan: it has no checks, retries, patches, MCP servers, agent, model, reasoning effort, operating system or expected answer of its own.",
    workiqOption: "A @workiq step is an answer from Microsoft 365, which is context and never proof: it has no checks, claims, retries, skills, MCP servers, model, reasoning effort, operating system, expected answer or search of its own.",
    workiqKind: "A @workiq step is an answer from Microsoft 365, which is context and never proof: it can't be a sign-off or a team step.",
    workiqApply: "A @workiq step doesn't start from another step's work: with apply=, it makes the Microsoft 365 changes that step proposed. Take out apply= first.",
    prOption: "A pull request step opens the pull request with the work before it: it takes only a time limit, an issue, who reviews and approves it, its labels, update=off, comments=off, ci=off, draft=on, merge=owner or merge=hold, and delegate=off.",
    prTarget: "A pull request step needs the folder of a peer or squad (@peer:folder or #squad:folder).",
    availabilityTarget: "Choose a peer (@peer), not a folder, a squad, @me or @workiq.",
    availabilityText: "An availability step takes no options or task text.",
    availabilityNow: "'now' is only for offline steps (offline @peer now).",
    reviewersOption: "Only a pull request step asks for reviews (reviewers=).",
    labelsOption: "Only a pull request step adds labels to its pull request (labels=).",
    updateOption: "Only a pull request step can turn off automatic updates (update=off).",
    updateValue: "Use update=off to turn off automatic pull request updates.",
    commentsOption: "Only a pull request step can leave review comments to people (comments=off).",
    commentsValue: "Use comments=off to leave review comments to people.",
    ciOption: "Only a pull request step can leave failing checks to people (ci=off).",
    ciValue: "Use ci=off to leave failing checks to people.",
    draftOption: "Only a pull request step can open a draft (draft=on).",
    draftValue: "Use draft=on to open a draft pull request.",
    mergeOption: "Only a pull request step can leave merging to the owner (merge=owner) or hold its merge (merge=hold).",
    mergeValue: "Use merge=owner to leave the merge to the owner, or merge=hold to hold it until you release it.",
    approversOption: "Only a pull request step says who approves it (approvers=).",
    approversValue: "Use approvers=auto, ask, people or none.",
    changesOption: "Only a sign-off says how often its approver may ask for changes (changes=).",
    moveAfterOption: "move-after= is for a model step pinned to a peer (@peer:folder move-after=N): how long it waits on its peer before it moves to its squad.",
    pinOption: "pin= is for a model step pinned to a peer (@peer:folder), without or #squad or move-after=.",
    pinValue: "Use pin=strict to keep the step on its peer, pin=own to keep it on your own peer, or pin=own:squad to also need that peer in a squad.",
    accessOption: "access=read is for a model step that only reads its folder: without verify=, attempts=, apply=, base= or mcp=.",
    accessValue: "Use access=read to have the step's model only read its folder.",
    fallbackTarget: "Only a model step pinned to a peer (@peer:folder) has a fallback squad (or #squad).",
    ownStep: (id) => `Step ${id} can't wait for itself.`,
  };

  const keyOf = (word) => word.slice(0, Math.max(word.indexOf("="), 0)) || null;
  const valueOf = (word) => word.slice(word.indexOf("=") + 1);
  /// The values of option word `word`: expect='s pattern is one, whatever commas it has.
  const splitValues = (word) => (keyOf(word) === "expect" ? [valueOf(word)] : valueOf(word).split(",")).filter(Boolean);
  /// The option `word` sets ("skill" for skills=a), or null if it isn't one.
  const optionOf = (word) => {
    const key = keyOf(word);
    return LISTS.get(key) ?? (SINGLE.has(key) ? key : null);
  };
  const isTarget = (word) => /^[@#]./.test(word);
  const isPrTarget = (word) => /^[@#][^:]+:.+/.test(word) && !isWorkiq(word) && !word.startsWith("@me:");
  const isAvailabilityTarget = (target) => target?.startsWith("@") && NAME.test(target.slice(1))
    && target !== "@me" && !isWorkiq(target);

  /// The line around `pos` and where its step's text ends: a line of a step's task
  /// text is read as the step's own line.
  function lineAt(text, pos) {
    const lines = linesOf(text);
    const found = lines.find((l) => l.start <= pos && pos <= l.end) ?? lines.at(-1);
    return lines[found.head];
  }

  /// Each line of `text` with where it starts and ends, how the parser reads it (see
  /// kindOf; "text" for a line that continues the task text of a step or the plan's
  /// description, about:), the index of the step or about: line it belongs to (its own
  /// for any other line) and, on a step or about: line, where its last continuation
  /// line ends.
  function linesOf(text) {
    let start = 0;
    const lines = text.split("\n").map((line, index) => {
      const at = { start, end: start + line.length, line, kind: kindOf(line), head: index, blockEnd: start + line.length };
      start = at.end + 1;
      return at;
    });
    const indent = (l) => l.match(/^\s*/)[0].length;
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].kind !== "step" && lines[i].kind !== "about") continue;
      const base = indent(lines[i].line);
      let last = i;
      for (let j = i + 1; j < lines.length; j++) {
        if (!lines[j].line.trim()) continue;
        if (indent(lines[j].line) <= base) break;
        last = j;
      }
      for (let k = i + 1; k <= last; k++) Object.assign(lines[k], { kind: "text", head: i });
      lines[i].blockEnd = lines[last].end;
      i = last;
    }
    return lines;
  }

  /// How the parser reads a line on its own, before matching step continuations.
  function kindOf(line) {
    const t = line.trim();
    return !t ? "empty" : t.startsWith("//") ? "comment" : HEADERS.find((key) => t.startsWith(`${key}:`)) ?? "step";
  }

  /// Sets an option on `step`: a list option adds its values (skill=a, then skill=b,
  /// is skill=a,b), another option replaces its value.
  function setOption(step, word) {
    const option = optionOf(word);
    const at = step.options.findIndex((o) => optionOf(o) === option);
    if (at < 0) {
      step.options.push(word);
    } else if (SINGLE.has(option)) {
      step.options[at] = word;
    } else {
      const have = step.options[at];
      const values = valueOf(have).split(",").filter(Boolean);
      for (const v of valueOf(word).split(",")) if (v && !values.includes(v)) values.push(v);
      step.options[at] = `${keyOf(have)}=${values.join(",")}`;
    }
  }

  /// Removes `word`'s values from the step's option (claims=C-1 from claims=C-1,C-2);
  /// an option left without values goes.
  function removeOption(step, word) {
    const at = step.options.findIndex((o) => optionOf(o) === optionOf(word));
    if (at < 0) return;
    const drop = splitValues(word);
    const values = splitValues(step.options[at]).filter((v) => !drop.includes(v));
    if (values.length) step.options[at] = `${keyOf(step.options[at])}=${values.join(",")}`;
    else step.options.splice(at, 1);
  }

  /// A step line's parts. Lenient, so a click can repair a line: parts out of order
  /// are found, repeated options are merged, and a line of plain words is what to do.
  function parseStep(line) {
    const words = line.trim().split(/\s+/).filter(Boolean);
    const step = { id: null, after: [], approve: false, team: false, pr: false, target: null, using: null, options: [], todo: "" };
    const found = [];
    let i = 0;
    if (NAME.test(words[0] ?? "") && !KEYWORDS.has(words[0])) step.id = words[i++];
    for (; i < words.length; i++) {
      const [word, next] = [words[i], words[i + 1]];
      const noKind = !step.target && !step.approve && !step.team && !step.pr && !step.availability;
      if (word === "after" && !step.target && !step.after.length && next) {
        step.after = next.split(",").filter(Boolean);
        i++;
      } else if (word === "approve" && noKind) {
        step.approve = true;
      } else if (word === "team" && noKind) {
        step.team = true;
      } else if (word === "pr" && noKind) {
        step.pr = true;
      } else if (AVAILABILITY.includes(word) && noKind) {
        step.availability = word;
      } else if (isTarget(word) && !step.target) {
        step.target = word;
      } else if (word === "or" && step.target && words[i - 1] === step.target && !step.fallback
        && !step.availability && /^#./.test(next ?? "")) {
        // A pinned step's fallback squad: `@peer:folder or #squad`.
        step.fallback = next;
        i++;
      } else if (step.availability) {
        if (step.availability === "offline" && step.target && word === "now" && !step.now) step.now = true;
        else break;
      } else if (word === "using" && step.target && !step.using && next) {
        step.using = next;
        i++;
      } else if (optionOf(word)) {
        found.push(word);
      } else {
        break;
      }
    }
    step.todo = words.slice(i).join(" ");
    if (step.id && i === 1 && words.length > 1) {
      step.todo = words.join(" ");
      step.id = null;
    }
    for (const word of found) setOption(step, word);
    return step;
  }

  /// A step as plan text, its parts in the order the parser reads them.
  const formatStep = (s) => [s.id, s.after.length ? `after ${s.after.join(",")}` : "", s.approve ? "approve" : "", s.team ? "team" : "", s.pr ? "pr" : "", s.availability,
    s.target, s.fallback ? `or ${s.fallback}` : "", s.now ? "now" : "", s.using ? `using ${s.using}` : "", ...s.options, s.todo].filter(Boolean).join(" ");

  /// The names of the plan's steps.
  const stepIds = (text) => linesOf(text).filter((l) => l.kind === "step")
    .map((l) => parseStep(l.line).id).filter(Boolean);
  /// The ids of the plan's claims.
  const claimIds = (text) => linesOf(text).filter((l) => l.kind === "claim")
    .map((l) => l.line.trim().match(/^claim:\s*(\S+)/)?.[1]).filter(Boolean);
  /// The first of make(from), make(from + 1), ... that isn't taken.
  function freeId(taken, make, from) {
    let n = from;
    while (taken.includes(make(n))) n++;
    return make(n);
  }
  const nextStepId = (text) => {
    const ids = stepIds(text);
    return freeId(ids, (n) => `step${n}`, ids.length + 1);
  };

  /// The change to make: replace [from, to) with `insert`, then select [start, end) of
  /// the line that starts at `lineStart`.
  const change = (from, to, insert, lineStart, [start, end]) =>
    ({ from, to, insert, select: [lineStart + start, lineStart + end] });

  /// Puts a new `line` on the cursor's line if it is empty, else on a line after it;
  /// after the plan's last line if the cursor is on a claim (claims come first).
  function placeLine(text, at, kind, line, select) {
    if (kind === "empty") return change(at.start, at.end, line, at.start, select);
    const pos = kind === "claim" ? text.length : at.blockEnd;
    const lead = pos === text.length && text.endsWith("\n") ? "" : "\n";
    return change(pos, pos, lead + line, pos + lead.length, select);
  }

  /// Adds `part` (who runs it, an option or `after STEP`) to the step on the cursor's
  /// line, where the plan syntax expects it, or else starts a new step with it. Returns
  /// the change and what to select after it, or {error} if the part doesn't fit.
  function addPart(text, pos, part, { target }) {
    const at = lineAt(text, pos);
    const kind = kindOf(at.line);
    const step = parseStep(kind === "step" ? at.line : "");
    if (isTarget(part)) {
      if (step.approve && part.startsWith("#")) return { error: ERRORS.squadSignoff };
      if (step.availability && !isAvailabilityTarget(part)) return { error: ERRORS.availabilityTarget };
      const workiq = isWorkiq(part);
      if (workiq && (step.approve || step.team)) return { error: ERRORS.workiqKind };
      if (step.pr && !isPrTarget(part)) return { error: ERRORS.prTarget };
      if (workiq && step.options.some((o) => NOT_IN_WORKIQ.has(optionOf(o)))) return { error: ERRORS.workiqOption };
      if (workiq && !isWorkiq(step.target) && valuesOf(step, "apply").length) return { error: ERRORS.workiqApply };
      // A sign-off is by a person: the peer, not one of its folders. Work IQ has no folders.
      step.target = step.approve || workiq ? part.split(":")[0] : part;
    } else if (part.startsWith("after ")) {
      const dep = part.slice("after ".length);
      if (dep === step.id) return { error: ERRORS.ownStep(dep) };
      if (!step.after.includes(dep)) step.after.push(dep);
    } else {
      if (step.availability) return { error: ERRORS.availabilityText };
      if (step.approve && NOT_IN_SIGNOFF.has(optionOf(part))) return { error: ERRORS.signoffOption };
      if (step.team && NOT_IN_TEAM.has(optionOf(part))) return { error: ERRORS.teamOption };
      if (step.pr && !IN_PR.has(optionOf(part))) return { error: ERRORS.prOption };
      if (!step.pr && optionOf(part) === "reviewers") return { error: ERRORS.reviewersOption };
      if (!step.pr && optionOf(part) === "labels") return { error: ERRORS.labelsOption };
      for (const [option, value] of [["update", "off"], ["comments", "off"], ["ci", "off"], ["draft", "on"], ["merge", ["owner", "hold"]], ["approvers", ["auto", "ask", "people", "none"]]]) {
        if (optionOf(part) !== option) continue;
        if (!step.pr) return { error: ERRORS[`${option}Option`] };
        if (![value].flat().includes(valueOf(part))) return { error: ERRORS[`${option}Value`] };
      }
      if (!step.approve && optionOf(part) === "changes") return { error: ERRORS.changesOption };
      if (optionOf(part) === "move-after" && (!movesFromPeer(step) || valuesOf(step, "pin").length)) {
        return { error: ERRORS.moveAfterOption };
      }
      if (optionOf(part) === "pin") {
        if (!movesFromPeer(step) || step.fallback || valuesOf(step, "move-after").length) return { error: ERRORS.pinOption };
        if (!PIN.test(valueOf(part))) return { error: ERRORS.pinValue };
      }
      if (optionOf(part) === "access") {
        if (valueOf(part) !== "read") return { error: ERRORS.accessValue };
        if (NOT_WITH_ACCESS.some((o) => valuesOf(step, o).length)) return { error: ERRORS.accessOption };
      }
      if (NOT_WITH_ACCESS.includes(optionOf(part)) && valuesOf(step, "access").length) return { error: ERRORS.accessOption };
      if (optionOf(part) === "delegate") {
        if (!step.approve && !step.pr) return { error: "Only a sign-off or pull request step can use delegate=off." };
        if (valueOf(part).toLowerCase() !== "off") return { error: "Use delegate=off to leave this review to a person." };
      }
      if (step.target === WORKIQ && NOT_IN_WORKIQ.has(optionOf(part))) return { error: ERRORS.workiqOption };
      if (optionOf(part) === "workiq") {
        setValues(step, "workiq", valueOf(part).split(",").filter(Boolean)
          .reduce((have, source) => toggleSource(have, source), valuesOf(step, "workiq")));
      } else {
        setOption(step, part);
      }
    }
    step.id ??= nextStepId(text);
    if (!step.availability) step.target ??= target;
    // Pull requests have an optional title; availability steps have no task text.
    step.todo ||= (kind === "step" && at.blockEnd > at.end) || step.pr || step.availability ? "" : TODO;
    const line = (kind === "step" ? at.line.match(/^\s*/)[0] : "") + formatStep(step);
    // Select a placeholder to type over: a new topic's name, or what to do.
    const topic = part === "save=topic" ? line.indexOf(" save=topic ") : -1;
    const select = topic >= 0 ? [topic + 6, topic + 11]
      : step.todo === TODO ? [line.length - TODO.length, line.length] : [line.length, line.length];
    return kind === "step" ? change(at.start, at.end, line, at.start, select) : placeLine(text, at, kind, line, select);
  }

  /// Adds a claim, a step or a sign-off as a line of its own and selects what to write
  /// in it. Claims go after the other claims (before the steps if there are none);
  /// steps and sign-offs after the cursor's line. A sign-off is on the step at the
  /// cursor, or the last step.
  function addLine(text, pos, what, { target, check }) {
    const at = lineAt(text, pos);
    const kind = kindOf(at.line);
    const claims = claimIds(text);
    const ids = stepIds(text);
    const proves = claims.length ? `claims=${claims[0]}` : "";
    const make = (head, todo) => {
      const line = [...head, todo].filter(Boolean).join(" ");
      return [line, [line.length - todo.length, line.length]];
    };
    if (what === "track") {
      // One per plan, at the top: select its issue number to type over.
      const lines = linesOf(text);
      const have = lines.find((l) => l.kind === "track");
      if (have) {
        const start = have.line.indexOf("track:") + "track:".length;
        return change(have.start, have.start, "", have.start, [start + (have.line[start] === " " ? 1 : 0), have.line.length]);
      }
      return change(0, 0, `track: #1\n`, 0, [8, 9]);
    }
    if (what === "claim") {
      const [line, select] = make(["claim:", freeId(claims, (n) => `C-${n}`, claims.length + 1)],
        "What must be true at the end");
      const lines = linesOf(text);
      const lastClaim = lines.filter((l) => l.kind === "claim").at(-1);
      if (lastClaim) return change(lastClaim.end, lastClaim.end, `\n${line}`, lastClaim.end + 1, select);
      const firstStep = lines.find((l) => l.kind === "step");
      if (firstStep) return change(firstStep.start, firstStep.start, `${line}\n`, firstStep.start, select);
      const lead = !text || text.endsWith("\n") ? "" : "\n";
      return change(text.length, text.length, lead + line, text.length + lead.length, select);
    }
    if (what === "step") {
      const id = freeId(ids, (n) => `step${n}`, ids.length + 1);
      // Only a step with a check can prove a claim: without one it would spoil it.
      const [line, select] = make([id, target, check ? `verify=${check}` : "", check ? proves : ""], TODO);
      return placeLine(text, at, kind, line, select);
    }
    const of = (kind === "step" && parseStep(at.line).id) || ids.at(-1);
    const id = ids.includes("review") ? freeId(ids, (n) => `review-${n}`, 2) : "review";
    const [line, select] = make([id, of ? `after ${of}` : "", "approve @me", proves],
      of ? `Check the result of ${of} and approve it` : "Approve it");
    return placeLine(text, at, kind, line, select);
  }

  /// Step line `line` with a peer target named by a shown-as name of several words
  /// (`@Office 2:app`, src/peer_names.rs) as one word, for a fix that sets who runs the step:
  /// such a name has no `:`, so the target runs to the word that names its folder, with no
  /// option or other target before it. Any other line is as it was.
  function oneWordTarget(line) {
    const words = [...line.matchAll(/\S+/g)];
    let i = NAME.test(words[0]?.[0] ?? "") && !KEYWORDS.has(words[0][0]) ? 1 : 0;
    if (words[i]?.[0] === "after") i += 2;
    if (["approve", "team", "pr", ...AVAILABILITY].includes(words[i]?.[0])) i++;
    const target = words[i];
    if (!target || !/^@[^:]+$/.test(target[0])) return line;
    const rest = words.slice(i + 1);
    const folder = rest.findIndex((w) => w[0].includes(":"));
    const name = rest.slice(0, folder + 1).map((w) => w[0]);
    if (folder < 0 || name.some((w) => /[=@#]/.test(w)) || !/^[^:]+:./.test(name.at(-1))) return line;
    const end = rest[folder].index + rest[folder][0].length;
    return `${line.slice(0, target.index)}${target[0]}${name.join("")}${line.slice(end)}`;
  }

  /// Makes a plan check fix's edits (Fix in src/plan.rs) on `text`: add or remove a
  /// step's option, set who runs a step, add a line after a step's, remove a claim, set or
  /// add a header, or replace the plan the check read with the plan it gives.
  function applyFix(text, edits) {
    for (const edit of edits) {
      if (edit.do === "set_text") {
        if (text === edit.from) text = edit.text;
        continue;
      }
      if (edit.do === "set_header") {
        text = setHeader(text, edit.header, edit.value);
        continue;
      }
      if (edit.do === "add_header") {
        text = addHeader(text, edit.header, edit.value);
        continue;
      }
      const lines = linesOf(text);
      if (edit.do === "remove_claim") {
        const at = lines.find((l) => l.kind === "claim" && claimIds(l.line)[0] === edit.claim);
        if (at) {
          text = at.end < text.length ? text.slice(0, at.start) + text.slice(at.end + 1)
            : text.slice(0, Math.max(at.start - 1, 0));
        }
        continue;
      }
      const at = lines.find((l) => l.kind === "step" && parseStep(l.line).id === (edit.step ?? edit.after));
      if (!at) continue;
      if (edit.do === "add_line") {
        text = `${text.slice(0, at.blockEnd)}\n${edit.line}${text.slice(at.blockEnd)}`;
        continue;
      }
      const step = parseStep(edit.do === "set_target" ? oneWordTarget(at.line) : at.line);
      if (edit.do === "set_target") {
        setTarget(step, edit.target);
        if (edit.target.startsWith("#")) step.fallback = null;
      } else {
        (edit.do === "add" ? setOption : removeOption)(step, edit.option);
      }
      const line = at.line.match(/^\s*/)[0] + formatStep(step);
      text = text.slice(0, at.start) + line + text.slice(at.end);
    }
    return text;
  }

  // ---------- the plan as a model, for the plan builder (ui/plan-builder.js) ----------
  /// The palette's placeholders (the plan check refuses to run them as they are).
  const TODO_CLAIM = "What must be true at the end";
  const blank = (text, todo) => !text.trim() || text.trim() === todo;

  /// The values of a step's option, by the option it sets ("skill", "claims", ...).
  function valuesOf(step, option) {
    const word = step.options.find((o) => optionOf(o) === option);
    return word ? splitValues(word) : [];
  }

  /// Sets a step's option to `values` (a list or one value) where it stands; no value
  /// removes it.
  function setValues(step, option, values) {
    const list = [].concat(values ?? []).map((v) => String(v).trim()).filter(Boolean);
    const at = step.options.findIndex((o) => optionOf(o) === option);
    if (!list.length) {
      if (at >= 0) step.options.splice(at, 1);
      return;
    }
    const word = `${at >= 0 ? keyOf(step.options[at]) : option}=${list.join(",")}`;
    if (at >= 0) step.options[at] = word;
    else step.options.push(word);
  }

  /// The workiq= sources `have` with `source` turned on or off: all searches everything,
  /// so it clears the others, and another source clears all (src/plan.rs refuses both).
  function toggleSource(have, source, on = true) {
    if (!on) return have.filter((v) => v !== source);
    if (source === "all") return ["all"];
    const rest = have.filter((v) => v !== "all");
    return rest.includes(source) ? rest : [...rest, source];
  }

  /// Sets who does a step. Microsoft 365 Copilot (@workiq) answers it: it has no folder,
  /// provider, or options it can't have (see NOT_IN_WORKIQ). Its agent= is a Work IQ agent's
  /// id, a peer's is one of your agents, so agent= goes when the step moves between them.
  function setTarget(step, target) {
    const workiq = isWorkiq(target);
    if (workiq) {
      for (const option of NOT_IN_WORKIQ) setValues(step, option, null);
      // The work a peer's step started from (apply=) isn't Microsoft 365 changes to make.
      if (!isWorkiq(step.target)) setValues(step, "apply", null);
      step.using = null;
    }
    if (workiq !== isWorkiq(step.target)) setValues(step, "agent", null);
    step.target = workiq ? WORKIQ : target;
  }

  /// The lines after the step or about: line `all[index]` that continue it, without
  /// their common indentation, as the parser reads them (src/plan.rs).
  function continuedOf(all, index) {
    const body = [];
    for (let i = index + 1; all[i]?.head === index && all[i].kind === "text"; i++) body.push(all[i].line.trimEnd());
    const indent = (l) => l.match(/^\s*/)[0].length;
    const common = Math.min(...body.filter(Boolean).map(indent));
    return body.map((l) => l.slice(common)).join("\n");
  }

  /// The lines after the step line `all[index]` that continue its task text.
  function moreOf(all, index) {
    const more = continuedOf(all, index);
    return parseStep(all[index].line).todo ? more : more.replace(/^\n+/, "");
  }

  /// Lines that continue a line, as the builder writes them: indented under it.
  const indented = (more) => (more ? more.split("\n").map((l) => (l ? `  ${l}` : "")) : []);

  /// A step's whole task text: what is on its line and the lines that continue it.
  const taskOf = (s) => (s.more ? (s.todo ? `${s.todo}\n${s.more}` : s.more) : s.todo);

  /// Sets a step's task text; its first line goes on the step's line, the rest continues it.
  function setTask(s, text) {
    const [first, ...rest] = text.split("\n");
    s.todo = first.split(/\s+/).filter(Boolean).join(" ");
    s.more = rest.join("\n").trimEnd();
  }

  /// The plan as the builder edits it: notes (comments before the first claim or step,
  /// and after the last), settings (with the kind: and about: lines as written), claims
  /// and steps, with their comments. Lenient, like the palette: a half-written line is
  /// a step with parts missing.
  function parsePlan(text) {
    const plan = { notes: [], track: null, projectLines: [], trackerLines: [], retroLines: [], resumeLines: [], delegateLines: [], checksLines: [], waitLines: [], supersedesLines: [], priorityLines: [], modelLines: [], kindLines: [], aboutLines: [], claims: [], steps: [] };
    let comments = [];
    const all = linesOf(text);
    for (const [index, { line, kind: lineKind }] of all.entries()) {
      if (lineKind === "text") continue;
      const t = line.trim();
      const kind = kindOf(t);
      if (kind === "empty") continue;
      if (kind === "comment") {
        comments.push(t.replace(/^\/\/ ?/, ""));
        continue;
      }
      if (["project", "tracker", "track", "retro", "resume", "delegate", "checks", "wait", "supersedes", "priority", "kind", "about"].includes(kind) || MODEL_HEADERS.includes(kind)) {
        if (kind === "track") plan.track = t.slice("track:".length).trim();
        // Keep invalid lines, too, so unrelated Builder changes don't silently fix them.
        else if (kind === "project") plan.projectLines.push(t);
        else if (kind === "tracker") plan.trackerLines.push(t);
        else if (kind === "retro") plan.retroLines.push(t);
        else if (kind === "resume") plan.resumeLines.push(t);
        else if (kind === "delegate") plan.delegateLines.push(t);
        else if (kind === "checks") plan.checksLines.push(t);
        else if (kind === "wait") plan.waitLines.push(t);
        else if (kind === "supersedes") plan.supersedesLines.push(t);
        else if (kind === "priority") plan.priorityLines.push(t);
        else if (kind === "kind") plan.kindLines.push(t);
        else if (kind === "about") plan.aboutLines.push(t, ...indented(continuedOf(all, index)));
        else plan.modelLines.push(t);
        plan.notes.push(...comments);
        comments = [];
        continue;
      }
      if (!plan.claims.length && !plan.steps.length) {
        plan.notes.push(...comments);
        comments = [];
      }
      if (kind === "claim") {
        const [, id, rest] = t.match(/^claim:\s*(\S*)\s*(.*)$/);
        const named = NAME.test(id);
        plan.claims.push({ id: named ? id : null, text: named ? rest : `${id} ${rest}`.trim(), notes: comments });
      } else {
        plan.steps.push({ ...parseStep(t), more: moreOf(all, index), notes: comments });
      }
      comments = [];
    }
    plan.notes.push(...comments);
    for (const c of plan.claims) c.id ??= freeId(plan.claims.map((x) => x.id), (n) => `C-${n}`, 1);
    for (const s of plan.steps) s.id ??= freeId(plan.steps.map((x) => x.id), (n) => `step${n}`, 1);
    return Object.assign(plan, modelsFrom(plan.modelLines));
  }

  /// The text of `plan` (notes, settings, claims, then steps), and what each line is:
  /// {claim} or {step} by id, so the plan check's "line N" points at a card.
  function formatPlan(plan) {
    const lines = [];
    const items = [];
    const add = (text, item = null) => {
      lines.push(text);
      items.push(item);
    };
    const note = (n, item) => add(`// ${n}`.trimEnd(), item);
    const gap = () => lines.length && lines.at(-1) !== "" && add("");
    plan.notes.forEach((n) => note(n));
    for (const line of plan.projectLines ?? []) add(line);
    for (const line of plan.trackerLines ?? []) add(line);
    if (plan.track) add(`track: ${plan.track}`);
    for (const line of plan.retroLines ?? []) add(line);
    for (const line of plan.resumeLines ?? []) add(line);
    for (const line of plan.delegateLines ?? []) add(line);
    for (const line of plan.checksLines ?? []) add(line);
    for (const line of plan.waitLines ?? []) add(line);
    for (const line of plan.supersedesLines ?? []) add(line);
    for (const line of plan.priorityLines ?? []) add(line);
    for (const key of MODEL_HEADERS) {
      for (const line of plan.modelLines ?? []) if (line.startsWith(`${key}:`)) add(line);
    }
    for (const line of [...(plan.kindLines ?? []), ...(plan.aboutLines ?? [])]) add(line);
    if (plan.claims.length) gap();
    for (const c of plan.claims) {
      c.notes?.forEach((n) => note(n, { claim: c.id }));
      add(`claim: ${c.id} ${c.text}`.trimEnd(), { claim: c.id });
    }
    if (plan.steps.length) gap();
    for (const s of plan.steps) {
      s.notes?.forEach((n) => note(n, { step: s.id }));
      add(formatStep(s), { step: s.id });
      for (const l of indented(s.more)) add(l, { step: s.id });
    }
    return { text: lines.join("\n"), items };
  }

  /// Renames step `from`, and where other steps wait for it or apply its work (a fan-in's
  /// apply= among the others it names).
  function renameStep(plan, from, to) {
    for (const s of plan.steps) {
      if (s.id === from) s.id = to;
      s.after = s.after.map((d) => (d === from ? to : d));
      const applied = valuesOf(s, "apply");
      if (applied.includes(from)) setValues(s, "apply", applied.map((d) => (d === from ? to : d)));
    }
  }

  /// Removes step `id`, and where other steps wait for it or apply its work (a fan-in keeps
  /// the others it applies).
  function removeStep(plan, id) {
    plan.steps = plan.steps.filter((s) => s.id !== id);
    for (const s of plan.steps) {
      s.after = s.after.filter((d) => d !== id);
      const applied = valuesOf(s, "apply");
      if (applied.includes(id)) setValues(s, "apply", applied.filter((d) => d !== id));
    }
  }

  /// Renames claim `from`, and where steps prove it.
  function renameClaim(plan, from, to) {
    for (const c of plan.claims) if (c.id === from) c.id = to;
    for (const s of plan.steps) setValues(s, "claims", valuesOf(s, "claims").map((c) => (c === from ? to : c)));
  }

  /// Removes claim `id`, and where steps prove it.
  function removeClaim(plan, id) {
    plan.claims = plan.claims.filter((c) => c.id !== id);
    for (const s of plan.steps) setValues(s, "claims", valuesOf(s, "claims").filter((c) => c !== id));
  }

  /// The steps that wait for step `id`, directly or not: it can't wait for them.
  function dependents(plan, id) {
    const found = new Set();
    for (let grew = true; grew;) {
      grew = false;
      for (const s of plan.steps) {
        if (!found.has(s.id) && s.id !== id && s.after.some((d) => d === id || found.has(d))) {
          found.add(s.id);
          grew = true;
        }
      }
    }
    return found;
  }

  /// What must be filled in or fixed before the plan can run, by card and field:
  /// {kind: "claim" | "step", index, field, message}.
  function needs(plan) {
    const out = [];
    const need = (kind, index, field, message) => out.push({ kind, index, field, message });
    const badName = "Use letters, digits, '-', '_' or '.'";
    plan.claims.forEach((c, i) => {
      if (!NAME.test(c.id)) need("claim", i, "id", badName);
      else if (plan.claims.findIndex((x) => x.id === c.id) < i) need("claim", i, "id", `Another claim is ${c.id}`);
      if (blank(c.text, TODO_CLAIM)) need("claim", i, "text", "Say what must be true");
    });
    plan.steps.forEach((s, i) => {
      if (!NAME.test(s.id) || KEYWORDS.has(s.id)) need("step", i, "id", badName);
      else if (plan.steps.findIndex((x) => x.id === s.id) < i) need("step", i, "id", `Another step is called ${s.id}`);
      if (s.availability) {
        if (!isAvailabilityTarget(s.target)) need("step", i, "target", ERRORS.availabilityTarget);
        if (s.availability !== "offline" && (s.now || /^now(?: |$)/.test(s.todo))) {
          need("step", i, "target", ERRORS.availabilityNow);
        } else if (s.using || s.options.length || taskOf(s).trim()) {
          need("step", i, "target", ERRORS.availabilityText);
        }
        return;
      }
      if (!s.target) need("step", i, "target", s.approve ? "Choose who signs off" : "Choose who does it");
      if (isWorkiq(s.target)) {
        if (s.approve || s.team) need("step", i, "target", ERRORS.workiqKind);
        else if (s.options.some((o) => NOT_IN_WORKIQ.has(optionOf(o)))) need("step", i, "target", ERRORS.workiqOption);
      }
      if (s.pr && s.target && !isPrTarget(s.target)) need("step", i, "target", ERRORS.prTarget);
      if (s.pr && s.options.some((o) => !IN_PR.has(optionOf(o)))) need("step", i, "target", ERRORS.prOption);
      if (!s.pr && valuesOf(s, "reviewers").length) need("step", i, "target", ERRORS.reviewersOption);
      if (!s.pr && valuesOf(s, "labels").length) need("step", i, "target", ERRORS.labelsOption);
      for (const [option, value] of [["update", "off"], ["comments", "off"], ["ci", "off"], ["draft", "on"], ["merge", ["owner", "hold"]], ["approvers", ["auto", "ask", "people", "none"]]]) {
        const values = s.options.filter((o) => optionOf(o) === option).map(valueOf);
        if (!values.length) continue;
        if (!s.pr) need("step", i, "target", ERRORS[`${option}Option`]);
        else if (values.some((v) => ![value].flat().includes(v))) need("step", i, "target", ERRORS[`${option}Value`]);
      }
      if (!s.approve && valuesOf(s, "changes").length) need("step", i, "target", ERRORS.changesOption);
      const pins = valuesOf(s, "pin");
      if (valuesOf(s, "move-after").length && (!movesFromPeer(s) || pins.length)) need("step", i, "target", ERRORS.moveAfterOption);
      if (pins.length && (!movesFromPeer(s) || s.fallback)) need("step", i, "target", ERRORS.pinOption);
      else if (pins.some((v) => !PIN.test(v))) need("step", i, "target", ERRORS.pinValue);
      const access = valuesOf(s, "access");
      if (access.some((v) => v !== "read")) need("step", i, "target", ERRORS.accessValue);
      else if (access.length && NOT_WITH_ACCESS.some((o) => valuesOf(s, o).length)) need("step", i, "target", ERRORS.accessOption);
      if (s.fallback && (s.approve || s.team || s.pr || !/^@[^:]+/.test(s.target ?? "") || s.target.split(":")[0] === "@me"
        || isWorkiq(s.target))) need("step", i, "target", ERRORS.fallbackTarget);
      // A pull request step without a title takes that of the work it opens; one that makes the
      // Microsoft 365 changes another proposed (@workiq apply=) needs no words either.
      const makesChanges = s.target === WORKIQ && valuesOf(s, "apply").length > 0;
      if (!s.pr && !makesChanges && blank(taskOf(s), TODO)) {
        need("step", i, "todo", s.approve ? "Say what to check before signing off" : "Say what this step should do");
      }
      if (!s.approve && !s.team && !s.pr && s.target !== WORKIQ && valuesOf(s, "claims").length
        && !valuesOf(s, "verify").length && !valuesOf(s, "force").length) {
        need("step", i, "claims", "Without a check, this step can't prove a claim: pick a check, or let a sign-off prove it");
      }
    });
    return out;
  }

  /// How the plan's run is tracked, from its `track:` line (as src/plan.rs reads it):
  /// { kind: "new", title } (no line: title "", or the new issue's title), { kind:
  /// "issue", number }, { kind: "workitem", id, … } (an existing work item in Azure Boards,
  /// #1891: see workItemOf), or { kind: "off" }.
  const TRACKER_REPO = new RegExp("^[a-z0-9-]+/[a-z0-9._-]+$", "i");
  const validTrackerRepo = (name) => TRACKER_REPO.test(name) && !/[/][.]{1,2}$/.test(name);
  const sameTrackerRepo = (a, b) => Boolean(a && b && a.toLowerCase() === b.toLowerCase());

  /// Whether `name` names an Azure DevOps project, whose Azure Boards track a run (#1891), rather
  /// than a GitHub repository: `ado:<organization>/<project>`, as a plan's tracker: and a
  /// tracker link take it (src/tracker/boards.rs names_boards).
  const namesBoards = (name) => /^\s*ado:/i.test(name ?? "");
  const AZURE_ORGANIZATION = /^[A-Za-z0-9][A-Za-z0-9-]{0,49}$/;
  const AZURE_NOT_IN_NAME = /[/\\:*?"<>|#%@=&+;,{}[\]~`$\p{Cc}]/u;

  /// The Azure DevOps project `name` names ({ organization, project }), as src/tracker/boards.rs
  /// BoardsProject::parse reads `ado:<organization>/<project>`; null for anything else.
  function boardsProject(name) {
    const text = String(name ?? "").trim();
    if (!namesBoards(text)) return null;
    const rest = text.slice("ado:".length).trimStart();
    const at = rest.indexOf("/");
    if (at < 0) return null;
    const [organization, project] = [rest.slice(0, at), rest.slice(at + 1)];
    const projectOk = project.trim() !== "" && [...project].length <= 255 && project !== "." && project !== ".."
      && !/^[- @]/.test(project) && !project.endsWith(" ") && !AZURE_NOT_IN_NAME.test(project);
    return AZURE_ORGANIZATION.test(organization) && projectOk ? { organization, project } : null;
  }

  /// Whether `ref` (an issue's { number, url }, as the agent gives a run's and its steps') is a
  /// work item in Azure Boards (#1891), as a run tracked there has (its own, and a Task per
  /// step), rather than a GitHub issue: its link is the work item's page.
  const WORK_ITEM_URL = /^https:\/\/[^/?#]+\/[^?#]+\/_workitems\/edit\/\d+(?:[/?#]|$)/i;
  const isWorkItem = (ref) => WORK_ITEM_URL.test(ref?.url ?? "");
  /// Work item type `type` with its article, as a sentence says it: "a User Story", "an Issue".
  const withArticle = (type) => `${/^(?:[aeio]|u(?!s|ni))/i.test(type) ? "an" : "a"} ${type}`;

  function namedIssue(value) {
    const bare = value.match(/^#?[+]?([0-9]+)$/);
    const qualified = !bare && value.match(/^([^#]+)#([0-9]+)$/);
    const number = Number(bare?.[1] ?? qualified?.[2]);
    if (!Number.isSafeInteger(number) || number <= 0) return null;
    if (bare) return { kind: "issue", number };
    if (validTrackerRepo(qualified[1])) return { kind: "issue", number, repo: qualified[1] };
    return null;
  }

  /// The issue `value` names with its host (#4430), as `host/owner/repo#N` or its address, for
  /// Plan › Draft: `repo` has the host. The agent reads it there, or says why it can't.
  function hostedIssue(value) {
    const named = value.match(/^https?:[/][/]([^/?#\s]+)[/]([^/?#\s]+[/][^/?#\s]+)[/]issues[/]([0-9]+)[/]?(?:[?#]\S*)?$/i)
      ?? value.match(/^([^/?#\s]+)[/]([^/?#\s]+[/][^/?#\s]+)#([0-9]+)$/);
    const number = Number(named?.[3]);
    if (!Number.isSafeInteger(number) || number <= 0 || !validTrackerRepo(named[2])) return null;
    return { kind: "issue", number, repo: `${named[1].toLowerCase()}/${named[2]}` };
  }

  /// The existing work item in Azure Boards `value` names (#1891), as src/plan.rs
  /// NamedWorkItem::parse reads `ado:<organization>/<project>#N`: workItemOf's; null for
  /// anything else.
  function namedWorkItem(value) {
    const text = String(value ?? "").trim();
    const at = text.lastIndexOf("#");
    const digits = text.slice(at + 1);
    const id = Number(digits);
    if (at < 0 || !/^[0-9]+$/.test(digits) || !Number.isSafeInteger(id) || id <= 0) return null;
    const project = boardsProject(text.slice(0, at));
    return project ? workItemOf(project, id) : null;
  }

  /// Work item `id` (null: its number is still to type) of Azure DevOps project `project`
  /// (boardsProject's): { kind: "workitem", id, organization, project, repo }, `repo` its
  /// project as a plan's tracker: names it, which tracks the run.
  const workItemOf = (project, id) => ({ kind: "workitem", id, ...project, repo: `ado:${project.organization}/${project.project}` });

  /// Work item `item` (namedWorkItem's) as a plan and Plan › Draft name it.
  const workItemRef = ({ repo, id }) => `${repo}#${id}`;

  function trackOf(text) {
    const value = headerOf(text, "track") ?? "";
    if (value.toLowerCase() === "off") return { kind: "off" };
    // An existing work item in Azure Boards (#1891). Without its number the plan check refuses
    // it: it is one still to type, in the project it names if that is one.
    if (namesBoards(value)) {
      const project = boardsProject(value.replace(/#[^#]*$/, ""));
      return namedWorkItem(value) ?? (project ? workItemOf(project, null) : { kind: "workitem", id: null });
    }
    return namedIssue(value) ?? hostedIssue(value) ?? { kind: "new", title: value };
  }

  /// What running the plan does with an existing issue only the agent can place (#4430), for the
  /// line under the tracking choice: one that names its host, or one of a plan in a project, whose
  /// tracker: places it only when it is the project's too. Null for any other: it is in
  /// trackerForPlan's repository. Null too for a work item in Azure Boards, and for an issue in
  /// another repository than tracker: names, which the line says to change.
  function placedNote(text) {
    const track = trackOf(text);
    if (track.kind !== "issue") return null;
    const works = `Running it works on ${issueRef(track)}`;
    if (track.repo?.split("/").length === 3) {
      return [`${works}, on the host it names: its repository needs a connected GitHub account there.`];
    }
    const project = headerOf(text, "project");
    const tracker = trackerOf(text);
    if (!project || namesBoards(tracker) || tracker != null && track.repo && !sameTrackerRepo(track.repo, tracker)) return null;
    return [`${works}, in the repository project ${project} has it in. The plan check asks which when the project doesn't say.`];
  }

  function headerOf(text, key) {
    const line = linesOf(text).find((l) => l.kind === key);
    return line ? line.line.trim().slice(key.length + 1).trim() : null;
  }

  function setHeader(text, key, value) {
    const have = linesOf(text).find((l) => l.kind === key);
    if (!have) return value == null ? text : `${key}: ${value}${text ? `\n${text}` : ""}`;
    if (value != null) return text.slice(0, have.start) + `${key}: ${value}` + text.slice(have.end);
    return removeLine(text, have);
  }

  const setTrack = (text, value) => setHeader(text, "track", value);

  /// Adds the header line `key: value` a plan may have several of (wait:), unless it has that
  /// line: after its other header lines, before its claims and steps.
  function addHeader(text, key, value) {
    const line = `${key}: ${value}`;
    const lines = linesOf(text);
    if (lines.some((l) => l.kind === key && l.line.trim() === line)) return text;
    const body = lines.find((l) => l.kind === "claim" || l.kind === "step");
    const prior = lines.filter((l) => (!body || l.start < body.start)
      && HEADERS.includes(l.kind) && l.kind !== "claim" && l.kind !== "about").at(-1);
    if (prior) return text.slice(0, prior.end) + `\n${line}` + text.slice(prior.end);
    return `${line}${text ? `\n${text}` : ""}`;
  }
  const trackerOf = (text) => headerOf(text, "tracker");
  const setTracker = (text, value) => setHeader(text, "tracker", value);
  const issueRef = ({ repo, number }) => `${repo ?? ""}#${number}`;

  function setTrackingRepo(text, value, linked) {
    return setTracker(text, !value || sameTrackerRepo(value, linked) ? null : value);
  }

  function removeLine(text, have) {
    // The line and the line break after it (before it, for the last line).
    return have.end < text.length
      ? text.slice(0, have.start) + text.slice(have.end + 1)
      : text.slice(0, Math.max(0, have.start - 1));
  }

  function modelsFrom(lines) {
    return Object.fromEntries(MODEL_HEADERS.map((key) => [key,
      lines.find((line) => line.startsWith(`${key}:`))?.slice(key.length + 1).trim() ?? null]));
  }

  /// The plan's model, effort and context window (null when absent); a step's own text
  /// isn't a setting.
  function modelsOf(text) {
    return modelsFrom(linesOf(text).filter((l) => MODEL_HEADERS.includes(l.kind)).map((l) => l.line.trim()));
  }

  /// Set or remove any of these headers without rewriting the rest of the plan. Omit a key
  /// to leave it alone; null removes it. New headers go after track: and the model headers
  /// before them, and before the body.
  function setModels(text, values) {
    for (const key of MODEL_HEADERS) {
      if (!(key in values)) continue;
      const value = values[key]?.trim();
      const lines = linesOf(text);
      const [first, ...duplicates] = lines.filter((l) => l.kind === key);
      for (const line of duplicates.reverse()) text = removeLine(text, line);
      if (first) {
        text = value ? text.slice(0, first.start) + `${key}: ${value}` + text.slice(first.end) : removeLine(text, first);
      } else if (value) {
        const body = lines.find((l) => l.kind === "claim" || l.kind === "step");
        const before = lines.filter((l) => !body || l.start < body.start);
        const earlier = MODEL_HEADERS.slice(0, MODEL_HEADERS.indexOf(key));
        const prior = before.filter((l) => l.kind === "tracker" || l.kind === "track" || earlier.includes(l.kind)).at(-1);
        if (prior) {
          text = text.slice(0, prior.end) + `\n${key}: ${value}` + text.slice(prior.end);
        } else {
          text = `${key}: ${value}${text ? `\n${text}` : ""}`;
        }
      }
    }
    return text;
  }

  const modelSteps = (text) => linesOf(text).filter((l) => l.kind === "step")
    .map((l) => parseStep(l.line))
    .filter((s) => s.target && !s.approve && !s.pr && !s.team && !s.availability && !isWorkiq(s.target));

  /// The plan's kind: its kind: line's value in lower case ("" if it has none), or null
  /// without the line.
  function planKind(text) {
    const line = linesOf(text).find((l) => l.kind === "kind");
    return line ? line.line.trim().slice("kind:".length).trim().toLowerCase() : null;
  }

  /// `text` with its kind: line set to `value` (`kind: value`), put after track: and
  /// the model settings if it has none; null takes it out, as it does a second one.
  function setKind(text, value) {
    const lines = linesOf(text);
    const [first, ...duplicates] = lines.filter((l) => l.kind === "kind");
    for (const line of duplicates.reverse()) text = removeLine(text, line);
    if (first) return value ? text.slice(0, first.start) + `kind: ${value}` + text.slice(first.end) : removeLine(text, first);
    if (!value) return text;
    const body = lines.find((l) => l.kind === "claim" || l.kind === "step" || l.kind === "about");
    const prior = lines.filter((l) => (!body || l.start < body.start) && (l.kind === "tracker" || l.kind === "track" || MODEL_HEADERS.includes(l.kind))).at(-1);
    return prior ? `${text.slice(0, prior.end)}\nkind: ${value}${text.slice(prior.end)}` : `kind: ${value}${text ? `\n${text}` : ""}`;
  }

  /// What a tracked run does with the plan's kind, for the line under the Kind choice:
  /// text and { code } parts, none without a kind or tracking. An issue the plan names
  /// keeps its own labels and type (src/tracker.rs).
  function kindNote(text) {
    const kind = KINDS.find((k) => k.value === planKind(text));
    const track = trackOf(text);
    if (!kind || track.kind === "off") return [];
    if (track.kind === "issue" && track.number) {
      return ["The issues the run makes for its steps are labelled ", { code: kind.label },
        ` (and typed Task where the repository has issue types); ${issueRef(track)} keeps its labels and type.`];
    }
    return ["The run's issue is labelled ", { code: kind.label }, ` (and typed ${kind.type} where the repository has issue types).`];
  }

  function defaultTrackerForPlan(text, state) {
    if (planKind(text) === "task" && state?.tasks) return state.tasks;
    return state?.tracker ?? null;
  }

  function trackerForPlan(text, state) {
    const chosen = trackerOf(text) ?? trackOf(text).repo;
    const linked = defaultTrackerForPlan(text, state);
    if (chosen == null) return linked;
    return [linked, state?.tracker, state?.tasks].find((t) => sameTrackerRepo(t?.repo, chosen)) ?? { repo: chosen };
  }

  /// What running the plan does on GitHub, or in Azure Boards (boardsNote), for the line under
  /// the tracking choice: `track` as trackOf reads it (an issue or work item without a number:
  /// its number isn't typed yet), `tracker` the linked tracker (repo, repo_url, login,
  /// visibility, board) and, for an issue it works on, what looking the issue up found:
  /// { issue }, { missing }, { error }, or nothing yet. Parts are text or links ({ text, href,
  /// label }); `warn` marks a note to read before running.
  function trackNote(track, tracker, found = null) {
    const note = (parts, warn = false) => ({ parts, warn });
    const inBoards = namesBoards(tracker?.repo);
    if (track.kind === "off") {
      return note([`Nothing goes to ${inBoards ? "Azure Boards" : "GitHub"}: the run is kept under Evidence runs only.`]);
    }
    if (!tracker) return note(["The run isn't tracked until you give a repository."]);
    if (inBoards) return boardsNote(track, tracker, note);
    // A work item's own project tracks the run (#1891): never a GitHub repository.
    if (track.kind === "workitem") {
      return note([track.repo ? `The work item is in ${track.repo}, not ${tracker.repo}: its project's Azure Boards track the run.`
        : "Name the work item as ado:organization/project#N."], true);
    }
    const base = tracker.repo_url || `https://${tracker.host || "github.com"}/${tracker.repo}`;
    const repo = { text: tracker.repo, href: `${base}/issues`, label: `${tracker.repo} issues on GitHub` };
    const board = tracker.board
      ? { text: `${tracker.board.title} board`, href: tracker.board.url, label: `The ${tracker.board.title} board on GitHub` }
      : null;
    const who = tracker.login ? `, assigned to ${tracker.login}` : "";
    const after = [
      ...(board ? [" They move on the ", board, " as the steps run, and each result is commented on its issue (one that may hold Microsoft 365 content stays off GitHub)."]
        : [" Each step's result is commented on its issue (one that may hold Microsoft 365 content stays off GitHub)."]),
      ...(tracker.visibility === "public" ? [" The repository is public: anyone can read them."]
        : tracker.visibility === "internal" ? [" The repository is internal: everyone in its enterprise can read them."]
          : tracker.visibility === "private" ? [" The repository is private."] : []),
    ];
    if (track.kind === "new") {
      const which = track.title ? `the issue “${track.title}”` : "an issue";
      return note([`Running it opens ${which} in `, repo, `, with a sub-issue per step${who}.`, ...after]);
    }
    if (!track.number) return note(["Type the number of an issue in ", repo, ": the run works on it, and its steps become sub-issues of it."]);
    const n = `#${track.number}`;
    if (!found) return note([`Looking up ${n} in `, repo, "…"]);
    if (found.error) return note([`Couldn't look up ${n}: ${found.error}`], true);
    if (!found.issue) return note([repo, ` has no issue ${n}: the plan would run without tracking. Check the number, or choose New issue.`], true);
    const issue = found.issue;
    const title = issue.title.length > 60 ? `${issue.title.slice(0, 59)}…` : issue.title;
    const link = { text: `${n} ${title}`, href: issue.url, label: `Issue ${n} ${issue.title} on GitHub` };
    const steps = `its steps become sub-issues of it (or take up the open ones an earlier run left)${who}.`;
    return issue.open
      ? note(["Running it works on ", link, " in ", repo, `: ${steps}`, ...after])
      : note([link, " is closed in ", repo, `: running it reopens it, and ${steps}`, ...after], true);
  }

  /// What running the plan does in an Azure DevOps project's Azure Boards (#1891), for
  /// trackNote's `note`: `tracker` names the project (the linked tracker also says its runs'
  /// work item type and its Azure Boards' page). A run there works on no GitHub issue, but may
  /// work on an existing work item of the project, which keeps its state.
  function boardsNote(track, tracker, note) {
    const project = boardsProject(tracker.repo);
    if (!project) return note(["Enter an Azure DevOps project as ado:organization/project."], true);
    if (track.kind === "issue") {
      return note(["A run tracked in Azure Boards can't work on a GitHub issue: name a work item there instead, choose New work item, or give a GitHub repository."], true);
    }
    const name = `${project.organization}/${project.project}`;
    const site = (p) => `https://dev.azure.com/${encodeURIComponent(p.organization)}/${encodeURIComponent(p.project)}`;
    const boards = { text: name, href: tracker.repo_url || `${site(project)}/_boards`, label: `${name}'s Azure Boards` };
    const tasks = " Each Task's state follows its step, and each result is commented on it (one that may hold Microsoft 365 content stays off Azure Boards).";
    if (track.kind === "workitem") {
      if (!track.id) return note(["Type the number of a work item in the Azure Boards of ", boards, ": the run works on it, and its steps become Tasks under it."]);
      const n = track.id;
      const own = track.organization ? track : project;
      const item = { text: `work item ${n}`, href: `${site(own)}/_workitems/edit/${n}`, label: `Work item ${n} in ${own.organization}/${own.project}'s Azure Boards` };
      return note(["Running it works on ", item, " in the Azure Boards of ", boards, ": its steps become Tasks under it.", tasks,
        ` Work item ${n} keeps its state; its discussion says when the run starts and how it ends.`]);
    }
    const type = tracker.work_item_type || "work item";
    const which = track.title ? `the ${type} “${track.title}”` : withArticle(type);
    return note([`Running it makes ${which} in the Azure Boards of `, boards, ", with a Task per step under it.", tasks]);
  }

  // ---------- the plan's parts, for its colors and the suggestions as you type ----------
  // An issue a text names: #N or owner/repo#N, as a word of its own.
  const ISSUE_IN_TEXT = /(?<![\w/#.-])(?:[A-Za-z0-9-]+\/[A-Za-z0-9._-]+)?#\d+(?!\w)/g;
  // An issue being typed: # and its number so far, after an owner/repo or not.
  const ISSUE_TYPED = /^(?:[A-Za-z0-9-]+\/[A-Za-z0-9._-]+)?#\d*$/;

  /// The words of `line`, with where each starts and ends in it.
  const wordsOf = (line) => [...line.matchAll(/\S+/g)].map((m) => ({ text: m[0], from: m.index, to: m.index + m[0].length }));

  /// The words of a step line, each with what the parser (src/plan.rs parse_step) reads it
  /// as, its role: name, after, refs (the steps after waits for), kind (approve, team, pr,
  /// online, pause, offline, and now after offline @peer), target, using, provider, option
  /// (with its key), unknown (a key=value the parser doesn't take as an option, so where
  /// what to do starts; with its key) or text. Without a target the rest is text.
  function stepWords(line) {
    const words = wordsOf(line);
    let i = 0;
    const take = (role, more = {}) => Object.assign(words[i++], { role }, more);
    if (words.length) take("name");
    if (words[i]?.text === "after") {
      take("after");
      if (words[i]) take("refs");
    }
    const kind = STEP_KINDS.includes(words[i]?.text) ? take("kind").text : null;
    const target = /^[@#]/.test(words[i]?.text ?? "") && take("target");
    if (target && kind === "offline" && words[i]?.text === "now") take("kind");
    // A pinned step's fallback squad: `or #squad` right after who runs it.
    if (target && !AVAILABILITY.includes(kind) && words[i]?.text === "or" && /^#./.test(words[i + 1]?.text ?? "")) {
      take("or");
      take("fallback");
    }
    if (target && !AVAILABILITY.includes(kind)) {
      while (words[i]) {
        const { text } = words[i];
        const key = text.slice(0, text.indexOf("="));
        if (text === "using") {
          take("using");
          if (words[i]) take("provider");
        } else if (text.includes("=") && OPTION_KEYS.has(key)) {
          take("option", { key });
        } else {
          break;
        }
      }
      const unknown = words[i]?.text.match(/^([A-Za-z][\w.-]*)=/);
      if (unknown) take("unknown", { key: unknown[1] });
    }
    while (words[i]) take("text");
    return words;
  }

  /// The text and issue parts of `line` from `from` to `to`, at `at` in the plan.
  function textTokens(line, from, to, at) {
    const out = [];
    const span = line.slice(from, to);
    const text = (a, b) => {
      const piece = span.slice(a, b);
      const lead = piece.length - piece.trimStart().length;
      const trimmed = piece.trim();
      if (trimmed) out.push({ type: "text", from: at + from + a + lead, to: at + from + a + lead + trimmed.length });
    };
    let last = 0;
    for (const m of span.matchAll(ISSUE_IN_TEXT)) {
      text(last, m.index);
      out.push({ type: "issue", from: at + from + m.index, to: at + from + m.index + m[0].length });
      last = m.index + m[0].length;
    }
    text(last, span.length);
    return out;
  }

  /// The parts of a step line at `at` in the plan.
  function stepTokens(line, at) {
    const out = [];
    const add = (type, from, to, more = {}) => {
      if (to > from) out.push({ type, from: at + from, to: at + to, ...more });
    };
    // Each of a word's comma-separated values from `from` on.
    const each = (type, word, from) => {
      let start = from;
      for (const value of word.text.slice(from - word.from).split(",")) {
        add(type, start, start + value.length);
        start += value.length + 1;
      }
    };
    const words = stepWords(line);
    for (const w of words) {
      if (w.role === "name") add("step", w.from, w.to, NAME.test(w.text) && !RESERVED.includes(w.text) ? {} : { invalid: true });
      else if (w.role === "after" || w.role === "using" || w.role === "or") add("keyword", w.from, w.to);
      else if (w.role === "refs") each("step-ref", w, w.from);
      else if (w.role === "kind") add("kind", w.from, w.to);
      else if (w.role === "target" || w.role === "fallback") add("target", w.from, w.to);
      else if (w.role === "provider") add("value", w.from, w.to);
      else if (w.role === "option" || w.role === "unknown") {
        const eq = w.from + w.key.length + 1;
        add("option", w.from, eq, { key: w.key, unknown: w.role === "unknown" });
        if (w.role === "unknown") add("value", eq, w.to);
        else if (w.key === "issue") add("issue", eq, w.to);
        else if (w.key === "apply") add("step-ref", eq, w.to);
        else if (LISTS.get(w.key) === "claims") each("claim-ref", w, eq);
        else add("value", eq, w.to);
      }
    }
    const text = words.find((w) => w.role === "text");
    if (text) out.push(...textTokens(line, text.from, words.at(-1).to, at));
    return out;
  }

  /// The parts of a header line (`key: value`), a line of linesOf with its indentation
  /// (`lead`) and where its text ends (`end`).
  function headerTokens({ line, start, kind }, lead, end) {
    const colon = lead + kind.length + 1;
    const out = [{ type: "header", key: kind, from: start + lead, to: start + colon }];
    const from = end - line.slice(colon, end).trimStart().length;
    const value = line.slice(from, end);
    if (!value) return out;
    // The issue, or work item in Azure Boards (#1891), the run works on.
    const named = kind === "track" && Boolean(namedIssue(value) || hostedIssue(value) || namedWorkItem(value));
    if (kind === "claim") {
      const id = value.match(/^\S+/)[0];
      out.push({ type: "claim", from: start + from, to: start + from + id.length, ...(NAME.test(id) ? {} : { invalid: true }) });
      out.push(...textTokens(line, from + id.length, end, start));
    } else if (kind === "about" || (kind === "track" && !named && value.toLowerCase() !== "off")) {
      // A description, or the title of the issue a run opens.
      out.push(...textTokens(line, from, end, start));
    } else {
      out.push({ type: named ? "issue" : "value", from: start + from, to: start + end });
    }
    return out;
  }

  /// The parts of `text`, as the plan parser reads them, for the plan's colors: in order,
  /// none overlapping, each {type, from, to} with where it starts and ends in `text`. Types:
  /// comment (a // line), header (`key:` of a header line, with its key), value (a header's
  /// or option's value, a provider), claim (a claim line's id), step (a step's name),
  /// keyword (after, using), step-ref (a step after or apply= names), claim-ref (one
  /// claims= names), kind (approve, team, pr, online, pause, offline, now), target (@peer,
  /// @peer:folder, @me, @workiq, #squad, #squad:folder), option (`key=` of an option, with
  /// its key; unknown: true for a key the parser doesn't take, so it reads it as what to
  /// do), issue (#N, owner/repo#N, issue=#N, track: #N, track: ado:organization/project#N)
  /// and text. A step name or claim id the parser refuses has invalid: true. Lines indented
  /// under a step or about: continue its text: they are text and issues, not steps or headers.
  function tokenize(text) {
    const out = [];
    for (const l of linesOf(text)) {
      const lead = l.line.length - l.line.trimStart().length;
      const end = l.line.trimEnd().length;
      if (l.kind === "comment") out.push({ type: "comment", from: l.start + lead, to: l.start + end });
      else if (l.kind === "text") out.push(...textTokens(l.line, lead, end, l.start));
      else if (l.kind === "step") out.push(...stepTokens(l.line, l.start));
      else if (l.kind !== "empty") out.push(...headerTokens(l, lead, end));
    }
    return out;
  }

  /// What is being typed at the caret `pos`, so the suggestions know what to offer: null,
  /// or {what, from, to, typed}, the part [from, to) a suggestion replaces and what is
  /// typed of it (from `from` to the caret). `what` is:
  /// - target: who runs a step, after @ or #, with the step's `kind` (approve, pr, ...;
  ///   null for a task) and its name, `step`;
  /// - issue: after # in issue= or track: (or anything in issue=), with which, `key`
  ///   (issue or track);
  /// - value: the value of a known option, with its `key`, the `option` it sets ("skill"
  ///   for skills=) and, for a list option, the one at the caret and the others `listed`;
  /// - step: a step name in after or apply= (`key`: after or apply), with the line's own
  ///   name, `step`, and the others `listed`;
  /// - line: what a line starts with (a header line or a step), at the start of an empty
  ///   line or in the only word of a line, typed from its start;
  /// - kind: a step's kind (approve, pr, ...), where it goes: after the step's name or the
  ///   steps after names, before who runs it, with the step's name, `step`, and whether
  ///   after can go there too, `after`;
  /// - key: an option's key, in the first word after who runs a step (or its options), or
  ///   between them and it, with the step's `kind` and name, `step`; `tail` is what goes
  ///   after the key when the caret is right before a word (a space).
  function typingAt(text, pos) {
    const at = linesOf(text).find((l) => l.start <= pos && pos <= l.end);
    if (at?.kind === "empty") {
      return pos === at.start ? { what: "line", from: at.start, to: at.end, typed: "" } : null;
    }
    if (at?.kind !== "step" && at?.kind !== "track") return null;
    const { line } = at;
    const col = pos - at.start;
    const found = (what, from, to, more = {}) => ({ what, from: at.start + from, to: at.start + to, typed: line.slice(from, col), ...more });
    if (at.kind === "track") {
      const colon = line.indexOf("track:") + "track:".length;
      const end = line.trimEnd().length;
      const from = end - line.slice(colon, end).trimStart().length;
      const typing = from < end && col >= from && col <= end && ISSUE_TYPED.test(line.slice(from, end));
      return typing ? found("issue", from, end, { key: "track" }) : null;
    }
    // The comma-separated value at the caret in [from, to), and the others.
    const listed = (what, from, to, more) => {
      const a = from + line.slice(from, col).lastIndexOf(",") + 1;
      const comma = line.slice(col, to).indexOf(",");
      const b = comma < 0 ? to : col + comma;
      const others = [...line.slice(from, Math.max(a - 1, from)).split(","), ...line.slice(b + 1, to).split(",")];
      return found(what, a, b, { ...more, listed: others.filter(Boolean) });
    };
    const words = stepWords(line);
    const step = words[0]?.text ?? null;
    const kind = words.find((w) => w.role === "kind")?.text ?? null;
    const word = words.find((w) => w.from <= col && col <= w.to);
    // A kind goes after the name, or after `after` and its steps, if the step has none.
    const kindAfter = (prior) => !kind && prior[0]?.role === "name"
      && (prior.length === 1 || (prior.length === 3 && prior[1].role === "after"));
    const kindAt = (from, to, prior) => found("kind", from, to, { step, after: prior.length === 1 });
    // Options go after who runs a step (not an availability step's), before what to do.
    const keys = words.some((w) => w.role === "target") && !AVAILABILITY.includes(kind);
    const firstText = words.find((w) => w.role === "text" || w.role === "unknown");
    const letters = (w) => /^[A-Za-z]+$/.test(w.text) && col === w.to;
    if (!word) {
      const prior = words.filter((w) => w.to < col);
      const before = prior.at(-1);
      const last = !words.some((w) => w.from > col);
      // Right after `after `, before anything else: the first step it waits for.
      if (before?.role === "after") return last ? found("step", col, col, { step, key: "after", listed: [] }) : null;
      if (kindAfter(prior)) return kindAt(col, col, prior);
      const optionsEnd = ["target", "fallback", "option", "provider"].includes(before?.role) && !(firstText?.to < col);
      return keys && optionsEnd ? found("key", col, col, { step, kind }) : null;
    }
    const prior = words.slice(0, words.indexOf(word));
    if (word.role === "name" && words.length === 1 && word.from === 0 && letters(word)) return found("line", 0, word.to);
    if (word.role === "target") {
      if (col > word.from) return found("target", word.from, word.to, { kind, step });
      return kindAfter(prior) ? kindAt(col, col, prior) : null;
    }
    if (word.role === "text" && letters(word) && kindAfter(prior)) return kindAt(word.from, word.to, prior);
    if (keys && word === firstText && word.role === "text") {
      if (letters(word)) return found("key", word.from, word.to, { step, kind });
      if (col === word.from) return found("key", col, col, { step, kind, tail: " " });
    }
    if (word.role === "refs") return listed("step", word.from, word.to, { step, key: "after" });
    if (word.role !== "option") return null;
    const eq = word.from + word.key.length + 1;
    if (col < eq) return null;
    if (word.key === "issue") return found("issue", eq, word.to, { key: "issue" });
    if (word.key === "apply") return found("step", eq, word.to, { step, key: "apply", listed: [] });
    const option = LISTS.get(word.key) ?? word.key;
    return LISTS.has(word.key) ? listed("value", eq, word.to, { key: word.key, option })
      : found("value", eq, word.to, { key: word.key, option });
  }

  /// Who or what a step's `target` is, in words, for the step (parseStep's) it runs.
  function targetMeaning(target, step) {
    if (isWorkiq(target)) return "Microsoft 365 (Work IQ): its answer is context for the steps after it, never proof";
    const [who, folder] = [target.split(":")[0], target.split(":").slice(1).join(":")];
    const name = who.slice(1);
    if (step.approve) return `who signs it off: ${who === "@me" ? "you, in this UI" : name}`;
    if (step.availability) return `the peer whose availability it changes: ${name}`;
    const runner = who === "@me" ? "you" : who === "#any" ? "the least busy connected peer on your allowlist"
      : who.startsWith("#") ? `the least busy online member of squad ${name}` : `peer ${name}'s agent`;
    const where = folder ? `in its folder ${folder}` : "in its data folder";
    if (step.pr) return `where the pull request is opened from: ${runner}, ${where}`;
    if (step.team) return `the lead whose team does it: ${runner}, ${where}`;
    return `who runs it: ${runner}, ${where}`;
  }

  /// What part `token` of plan `text` (one of tokenize's) means, in one line, for the plan's
  /// colors to say where it is pointed at or the caret is: null for text, values and an
  /// option key the parser doesn't take (what is wrong there says it).
  function partMeaning(text, token) {
    const word = text.slice(token.from, token.to);
    const before = text.slice(text.lastIndexOf("\n", token.from - 1) + 1, token.from);
    switch (token.type) {
      case "comment": return "a comment: the plan check and the run skip it";
      case "header": return MEANINGS.headers[token.key] ?? null;
      case "claim": return `a claim's id: the steps that prove it name it in claims=${word}`;
      case "claim-ref": {
        const claim = linesOf(text).map((l) => l.kind === "claim" && /^claim:\s*(\S+)\s*(.*)$/.exec(l.line.trim()))
          .find((m) => m && m[1] === word);
        return claim ? `the claim this step proves: ${word}${claim[2] ? `, ${claim[2]}` : ""}` : `a claim this step proves: the plan has no claim ${word}`;
      }
      case "step": return "the step's name: other steps name it in after and apply=";
      case "step-ref": return before.endsWith("apply=") ? `the step whose work this one starts from: ${word}`
        : `a step this one waits for: ${word}`;
      case "keyword": return word === "or" ? FALLBACK_MEANING : MEANINGS.words[word] ?? null;
      case "kind": return MEANINGS.kinds[word] ?? MEANINGS.words[word] ?? null;
      case "target": return /(?:^|\s)or\s+$/.test(before)
        ? `where it goes when it waits on its peer for move-after= minutes: squad ${word.slice(1)}`
        : targetMeaning(word, parseStep(lineAt(text, token.from).line));
      case "option": return token.unknown ? null : MEANINGS.options[token.key] ?? null;
      case "issue": return before.endsWith("issue=") ? "the issue the step works on: it gets the issue's text"
        : /^\s*track:\s*$/.test(before) ? (namesBoards(word) ? "the work item in Azure Boards the run works on: its steps become Tasks under it"
          : "the issue the run works on: its steps become sub-issues of it")
          : "an issue this text names";
      default: return null;
    }
  }

  // A name or reference being typed in free text: @ or # where a word starts (not in an
  // e-mail address, owner/repo#N, an HTML entity or after another @ or #, as markdown.js
  // reads them), then what a name, a squad, an issue's number or a word of its title takes.
  const MENTION_TYPED = /(?<![\w@.#&/`-])[@#][\w.:-]*$/;
  const PEOPLE_MENTION_TYPED = /(?<![\p{L}\p{M}\p{N}_@.#&/`-])(?:@[\p{L}\p{M}\p{N}_.'’:-]*|#[\w.:-]*)$/u;

  /// typingAt for free text (a chat message): what is typed at the caret `pos` of `text`,
  /// null or {what: "mention", from, to, typed, next}: the @name or #reference at the caret
  /// (what it is so far, `typed`, up to the caret; [from, to) the part a suggestion replaces,
  /// without the punctuation that may end a sentence) and the character after it, `next`.
  /// Nothing in code: inline (`…`) or in a fenced block.
  function mentionAt(text, pos, people = false) {
    const start = text.lastIndexOf("\n", pos - 1) + 1;
    const m = (people ? PEOPLE_MENTION_TYPED : MENTION_TYPED).exec(text.slice(start, pos));
    if (!m) return null;
    const fences = text.slice(0, start).split("\n").filter((l) => /^\s*```/.test(l)).length;
    const ticks = text.slice(start, start + m.index).split("`").length - 1;
    if (fences % 2 || ticks % 2) return null;
    const word = people && m[0].startsWith("@") ? /^[\p{L}\p{M}\p{N}_.'’:-]*/u : /^[\w.:-]*/;
    const rest = word.exec(text.slice(pos))[0].replace(/[.:'’-]+$/, "");
    const to = pos + rest.length;
    return { what: "mention", from: start + m.index, to, typed: m[0], next: text.charAt(to) };
  }

  return {
    addPart, addLine, applyFix, stepIds, claimIds, parseStep, formatStep, ERRORS,
    KEYWORDS, AVAILABILITY, isAvailabilityTarget,
    parsePlan, formatPlan, valuesOf, setValues, renameStep, removeStep, renameClaim, removeClaim,
    dependents, needs, isTodo: (text) => blank(text, TODO), isTodoClaim: (text) => blank(text, TODO_CLAIM),
    taskOf, setTask, lineKinds: (text) => linesOf(text).map((l) => ({ kind: l.kind, head: l.head })),
    trackOf, placedNote, setTrack, namedIssue, hostedIssue, issueRef, namedWorkItem, workItemRef, trackerOf, setTracker, setTrackingRepo, validTrackerRepo, sameTrackerRepo,
    namesBoards, boardsProject, isWorkItem, withArticle,
    defaultTrackerForPlan, trackerForPlan, trackNote, WORKIQ, WORKIQ_SOURCES, isWorkiq, toggleSource, setTarget,
    modelsOf, setModels, modelSteps, KINDS, planKind, setKind, kindNote,
    tokenize, typingAt, mentionAt, takesOption, partMeaning,
    GRAMMAR: { headers: HEADERS, options: [...OPTION_KEYS], kinds: STEP_KINDS, reserved: RESERVED, meanings: MEANINGS },
  };
})();
