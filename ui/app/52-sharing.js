// ---------- knowledge sharing ----------
// Sharing scopes (#1551): who plan steps may give each knowledge topic, and each skill of your
// own, to. The Knowledge section and the skills lists show each one's scope; the dialog that
// shows a topic or skill changes it, and a topic's personal mark. A plan step that would take
// one beyond its scope waits under Waiting for your approval, which names it by its name, size
// and hash, the peer and why, never its text. On an agent that runs other people's tasks, the
// knowledge their agents sent waits under Knowledge for you to keep it or not. The agent takes
// all of this only with the page's token: only you change a scope or approve a share.

/** The peers (@name) and squads (#name) a Named peers scope names. */
function sharingTargets(sharing) {
  return [...(sharing.peers ?? []).map((p) => `@${p}`), ...(sharing.squads ?? []).map((s) => `#${s}`)];
}

/** A sharing scope's name in short, as its badge and its choice in the Sharing box say it. */
function sharingScopeName(scope) {
  return { private: "Private", own: "Own peers", peers: "Named peers", any: "Any peer" }[scope] ?? scope;
}

/** A scope as the agent words it ("own", "peers @alice, #devboxes") in the page's names ("Own
 * peers", "Named peers: @alice, #devboxes"). */
function sharingScopeWords(scope) {
  const named = /^peers (.+)$/.exec(scope);
  return named ? `${sharingScopeName("peers")}: ${named[1]}` : sharingScopeName(scope);
}

/** Who a topic or skill with `sharing` goes to, in a few words for a list's line ("shared with
 * your own peers, @alice and #devboxes"); `sharing` is missing when it can't be read. */
function sharingSummary(sharing) {
  if (!sharing) return "its sharing can't be read, so no plan step gets it";
  switch (sharing.scope) {
    case "private": return "private to you";
    case "own": return "shared with your own peers";
    case "peers": return `shared with your own peers, ${andList.format(sharingTargets(sharing))}`;
    case "any": return "shared with any peer";
    default: return `shared as ${sharing.scope}`;
  }
}

/** Why a topic or skill (`kind`) named `name` has its scope, in a sentence. */
function sharingWhy(sharing, kind, name) {
  switch (sharing.why) {
    case "chosen": return "You chose it.";
    case "personal": return sharingDecisions(kind, name)
      ? "Your decisions start private and marked personal: they stay private until you give them another scope."
      : "You marked it personal: it stays private until you give it another scope.";
    case "unlabeled": return "It holds Microsoft 365 content with no label information: it stays private until you give it a scope.";
    default:
      if (kind === "skill") return "Every skill of yours starts as Any peer.";
      return sharing.scope === "own" ? "A new topic starts as Own peers." : "Topics from before sharing scopes keep Any peer.";
  }
}

/** Whether topic or skill (`kind`) `name` is the owner's decisions, which the agent keeps private
 * and marked personal until the owner gives them another scope (the owner didn't mark them). */
function sharingDecisions(kind, name) {
  return kind === "topic" && name === "owner-decisions";
}

/** Who it goes to now and why, in sentences, as the Sharing box and the badge's tooltip say it. */
function sharingNow(sharing, kind, name) {
  const said = sharing.scope === "private" ? "private to you: no plan step gets it" : sharingSummary(sharing);
  const mark = sharingDecisions(kind, name) ? " It is marked personal." : " You marked it personal.";
  const marked = sharing.personal && sharing.why !== "personal" ? mark : "";
  return `${said[0].toUpperCase()}${said.slice(1)}. ${sharingWhy(sharing, kind, name)}${marked}`;
}

/** A topic's or skill's (`kind`, named `name`) scope as a badge, who it goes to and why in its
 * tooltip. */
function sharingBadge(sharing, kind, name) {
  if (!sharing) {
    return el("span", {
      class: "badge warn sharing-badge", title: "What you set for its sharing can't be read: no plan step gets it until it can.",
      text: "Not shared",
    });
  }
  return el("span", {
    class: "badge neutral sharing-badge", "data-scope": sharing.scope, title: sharingNow(sharing, kind, name),
    text: sharingScopeName(sharing.scope),
  });
}

/** A size in characters, its count agreeing ("1 character", "1,200 characters"). */
function knowledgeChars(n) {
  return `${Number(n).toLocaleString()} character${n === 1 ? "" : "s"}`;
}

/** Fills the run dialog's Sharing box for knowledge topic or skill `name` (`kind`: "topic" or
 * "skill") from what GET /api/kb/{topic} or /api/skills/{name} answered (`res`): who it goes to
 * now and why, with the form that changes it. A skill that isn't your own has no scope, and a
 * topic whose sharing can't be read says why. */
function showSharing(kind, name, res) {
  const box = $("#run-sharing");
  const body = $("#run-sharing-body");
  if (res.sharing) {
    body.replaceChildren(sharingForm(kind, name, res.sharing));
  } else if (res.sharing_error) {
    body.replaceChildren(el("p", {
      class: "warn-text small", text: `What you set for its sharing can't be read, so no plan step gets it: ${res.sharing_error}`,
    }));
  } else if (kind === "skill") {
    body.replaceChildren(el("p", {
      class: "muted small", text: "Built-in and plugin skills go with every plan step that names them: only your own skills have a sharing scope.",
    }));
  } else {
    hideSharing();
    return;
  }
  box.hidden = false;
}

/** Hides the run dialog's Sharing box: the dialog shows no topic or skill now. */
function hideSharing() {
  $("#run-sharing").hidden = true;
  $("#run-sharing-body").replaceChildren();
}

/** The fields that choose who a `kind` ("topic" or "skill") goes to, their ids starting with `id`:
 * the four scopes in one row, with what the chosen one does under it; beside them a topic's
 * personal mark, which picks Private as saving it does, and says so; for Named peers, the peers
 * on your allowlist and your squads (and any the scope names that are gone), with a filter. The
 * run dialog's Sharing box and New topic share them. Returns `nodes`, to show in order;
 * `fill(sharing)`, which shows a sharing; `chosen()`, what they choose now; `changes(saved,
 * choice)`, what PUT /api/scopes/… takes to make `saved` that choice, {} when nothing;
 * `check()`, which says what the choice still needs in place of the hint, and returns whether it
 * needs nothing; `say(text)`, which says any other problem there ("" for none); and where the
 * focus goes: `picked()`, the scope chosen, and `firstPick()`, the first peer or squad to pick.
 * A change takes the message away, unless it still holds. */
function sharingFields(kind, id) {
  let filled = {};
  // Whether the message says what is missing: it then stands until that is picked.
  let asking = false;
  const choices = [
    ["private", "No plan step's prompt gets it: only you have it."],
    ["own", "Your own peers: your machines and your digital workers."],
    ["peers", "Your own peers, and the peers and squads you pick."],
    ["any", "Any peer a plan step goes to."],
  ].map(([scope, what]) => {
    const input = el("input", { type: "radio", name: `${id}-scope`, value: scope, "aria-describedby": `${id}-${scope}-what` });
    const row = el("label", { class: "check sharing-choice" }, input,
      el("span", { class: "sharing-choice-name", text: sharingScopeName(scope) }));
    const hint = el("p", { class: "muted small", id: `${id}-${scope}-what`, text: what });
    return { scope, input, row, hint };
  });
  const error = el("p", { class: "form-error", id: `${id}-error`, role: "alert" });
  const personal = kind === "topic"
    ? el("input", { type: "checkbox", id: `${id}-personal`, "aria-describedby": `${id}-personal-hint` })
    : null;
  const notice = el("span", { class: "small", id: `${id}-personal-notice`, role: "status" });

  const peersBox = el("div", { class: "sharing-picks", id: `${id}-peers` });
  const squadsBox = el("div", { class: "sharing-picks", id: `${id}-squads` });
  const groups = [["Peers", peersBox], ["Squads", squadsBox]].map(([name, box]) => (
    { box, node: el("fieldset", { class: "field" }, el("legend", { text: name }), box) }));
  const list = el("div", { class: "sharing-list" }, ...groups.map((g) => g.node));
  const filter = el("input", {
    type: "text", id: `${id}-filter`, maxlength: "100", spellcheck: "false", autocomplete: "off", autocapitalize: "off",
  });
  const noMatch = el("span", { class: "muted small", id: `${id}-filter-status`, role: "status" });
  const find = el("div", { class: "sharing-find" },
    el("label", { for: filter.id, text: "Filter peers and squads" }), filter, noMatch);
  const pickedNames = el("p", { class: "small sharing-picked", id: `${id}-picked` });
  const named = el("div", { class: "sharing-named", role: "group", "aria-label": sharingScopeName("peers") }, find, pickedNames, list);

  /** Checkboxes in `box` for `names` and for the `kept` ones the scope names, `kept` checked. */
  const picks = (box, names, kept, mark, none) => {
    const all = [...new Set([...names, ...kept])].sort();
    box.replaceChildren(...(all.length
      ? all.map((n) => el("label", { class: "check" },
        el("input", { type: "checkbox", value: n, checked: kept.includes(n) }),
        el("span", { text: `${mark}${n}` })))
      : [el("p", { class: "muted small", text: none })]));
  };
  const checked = (box) => [...box.querySelectorAll("input:checked")].map((b) => b.value);
  const chosen = () => ({
    scope: choices.find((c) => c.input.checked)?.scope ?? filled.scope,
    peers: checked(peersBox),
    squads: checked(squadsBox),
    personal: Boolean(personal?.checked),
  });
  const same = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
  const picked = () => (choices.find((c) => c.input.checked) ?? choices[0]).input;
  const rows = () => groups.flatMap((g) => [...g.box.querySelectorAll("label")]);
  const missing = () => {
    const c = chosen();
    return c.scope === "peers" && !c.peers.length && !c.squads.length
      ? "Pick at least one peer or squad, or choose another scope." : "";
  };
  /** Shows the rows that match the filter, and those picked whatever it says. */
  const narrow = () => {
    const words = filter.value.trim().toLowerCase();
    let matches = 0;
    for (const { box, node } of groups) {
      let shown = 0;
      for (const row of box.querySelectorAll("label")) {
        const fits = row.textContent.toLowerCase().includes(words);
        row.hidden = !fits && !row.querySelector("input").checked;
        if (fits) matches += 1;
        if (!row.hidden) shown += 1;
      }
      node.hidden = Boolean(words) && !shown;
    }
    list.hidden = groups.every((g) => g.node.hidden);
    const said = words && !matches ? "No peer or squad matches." : "";
    if (noMatch.textContent !== said) noMatch.textContent = said;
  };
  /** Says `text` under the row, in place of the chosen scope's hint, as that scope's description
   * too; `asks`: it says what is missing. */
  const tell = (text, asks) => {
    asking = asks;
    if (error.textContent !== text) error.textContent = text;
    for (const row of rows()) {
      const input = row.querySelector("input");
      if (asks) {
        input.setAttribute("aria-invalid", "true");
        input.setAttribute("aria-describedby", error.id);
      } else {
        input.removeAttribute("aria-invalid");
        input.removeAttribute("aria-describedby");
      }
    }
    // It gets the focus when it hides every pick.
    if (asks) filter.setAttribute("aria-describedby", error.id);
    else filter.removeAttribute("aria-describedby");
    const now = chosen();
    named.hidden = now.scope !== "peers";
    for (const c of choices) {
      const replaced = Boolean(text) && c.scope === now.scope;
      c.hint.hidden = Boolean(text) || c.scope !== now.scope;
      c.input.setAttribute("aria-describedby", replaced ? error.id : c.hint.id);
    }
    const names = sharingTargets(now);
    pickedNames.textContent = names.length ? `Picked: ${names.join(", ")}` : "None picked yet";
  };

  for (const c of choices) c.input.addEventListener("change", () => { notice.textContent = ""; });
  personal?.addEventListener("change", () => {
    const was = chosen().scope;
    // Marked personal, it is private, as saving it makes it.
    const moves = personal.checked && !filled.personal && was !== "private";
    if (moves) for (const c of choices) c.input.checked = c.scope === "private";
    notice.textContent = moves ? `Scope changed from ${sharingScopeName(was)} to ${sharingScopeName("private")}.` : "";
  });
  // Filtering changes nothing the form saves: it is no edit to its dialog, and Enter sends nothing.
  filter.addEventListener("input", (e) => {
    e.stopPropagation();
    narrow();
  });
  filter.addEventListener("change", (e) => e.stopPropagation());
  filter.addEventListener("keydown", (e) => {
    if (e.key === "Enter") e.preventDefault();
  });
  const scopes = el("fieldset", { class: "field sharing-choices" },
    el("legend", { text: `Who plan steps may give this ${kind} to` }),
    el("div", { class: "sharing-row" },
      el("div", { class: "segmented sharing-scopes" }, ...choices.map((c) => c.row)),
      personal ? el("label", { class: "check sharing-personal", for: personal.id }, personal, el("span", { text: "Personal" })) : null,
      personal ? notice : null),
    el("div", { class: "sharing-said" }, ...choices.map((c) => c.hint), error),
    personal ? el("p", {
      class: "muted small", id: `${id}-personal-hint`,
      text: "A personal topic is private until you give it another scope, and delegated knowledge approvals never share it.",
    }) : null);
  for (const node of [scopes, named]) {
    node.addEventListener("change", () => {
      const still = asking ? missing() : "";
      tell(still, Boolean(still));
      // Unpicked, a row the filter doesn't match goes; the focus it had goes to the filter.
      const at = document.activeElement;
      narrow();
      if (rows().some((row) => row.hidden && row.contains(at))) filter.focus();
    });
  }
  return {
    nodes: [scopes, named],
    chosen,
    picked,
    say: (text) => tell(text, false),
    check() {
      const text = missing();
      tell(text, Boolean(text));
      return !text;
    },
    firstPick() {
      const all = rows();
      if (!all.length) return picked();
      return all.find((row) => !row.hidden)?.querySelector("input") ?? filter;
    },
    fill(sharing) {
      filled = sharing;
      for (const c of choices) c.input.checked = c.scope === sharing.scope;
      picks(peersBox, (state.trusted ?? []).map((t) => t.name), sharing.peers ?? [], "@", "No peers on your allowlist yet.");
      picks(squadsBox, (state.squads ?? []).filter((s) => !s.built_in).map((s) => s.name), sharing.squads ?? [], "#",
        "No squads of your own yet.");
      if (personal) personal.checked = Boolean(sharing.personal);
      notice.textContent = "";
      filter.value = "";
      find.hidden = !rows().length;
      narrow();
      tell("", false);
    },
    changes(saved, choice = chosen()) {
      const body = {};
      // Marking it personal makes it private unless a scope goes with it, even the one it has.
      const marks = personal && choice.personal && !saved.personal;
      if (choice.scope !== saved.scope || (marks && choice.scope !== "private") || (choice.scope === "peers"
        && !(same(choice.peers, saved.peers ?? []) && same(choice.squads, saved.squads ?? [])))) {
        body.scope = choice.scope;
        if (choice.scope === "peers") Object.assign(body, { peers: choice.peers, squads: choice.squads });
      }
      if (personal && choice.personal !== Boolean(saved.personal)) body.personal = choice.personal;
      return body;
    },
  };
}

/** Makes `body` (sharingFields' changes()) of the sharing of topic or skill `name` (`kind`):
 * resolves with its sharing now. */
async function putSharing(kind, name, body) {
  const res = await api(`/api/scopes/${kind === "skill" ? "skills" : "topics"}/${encodeURIComponent(name)}`, {
    method: "PUT", body: JSON.stringify(body),
  });
  return res.sharing;
}

/** The form that changes the sharing of topic or skill `name` (`kind`), `sharing` now, with
 * sharingFields. Save sharing sends only what changed (PUT /api/scopes/topics/{name} or
 * /api/scopes/skills/{name}), saying "Saving…"; a refusal shows inline in the agent's words,
 * keeping the choices; Cancel puts back what is saved. */
function sharingForm(kind, name, sharing) {
  const id = "run-sharing";
  let saved = sharing;
  let saving = false;
  const now = el("p", { class: "small", id: `${id}-now`, role: "status" });
  const fields = sharingFields(kind, id);
  const cancel = el("button", { type: "button", class: "btn small", id: `${id}-cancel`, text: "Cancel" });
  const save = el("button", { type: "submit", class: "btn small primary", id: `${id}-save`, text: "Save sharing" });
  const sync = () => {
    const unchanged = !Object.keys(fields.changes(saved)).length;
    save.disabled = saving || unchanged;
    cancel.disabled = saving || unchanged;
  };
  const fill = (fresh) => {
    fields.fill(fresh);
    now.textContent = sharingNow(fresh, kind, name);
    sync();
  };

  cancel.addEventListener("click", () => {
    fill(saved);
    fields.picked().focus();
  });
  const form = el("form", { class: "sharing-form", novalidate: true, "aria-label": `Sharing of ${kind} ${name}` },
    ...fields.nodes,
    el("div", { class: "form-actions" }, cancel, save));
  form.addEventListener("change", sync);
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    if (save.disabled) return;
    if (!fields.check()) {
      fields.firstPick().focus();
      return;
    }
    const body = fields.changes(saved);
    saving = true;
    save.textContent = "Saving…";
    sync();
    let done = false;
    try {
      saved = await putSharing(kind, name, body);
      done = true;
    } catch (err) {
      fields.say(err.message);
    }
    saving = false;
    save.textContent = "Save sharing";
    if (done) {
      fill(saved);
      toast(`${kind === "skill" ? "Skill" : "Topic"} ${name}: ${sharingSummary(saved)}${saved.personal ? ", marked personal" : ""}`);
    } else {
      sync();
    }
    // Saved, there is nothing left to save: the choice it saved keeps the focus.
    if (form.isConnected && (focusLost() || (done && document.activeElement === save))) (done ? fields.picked() : save).focus();
    // Its list shows the new scope.
    if (done) await (kind === "skill" ? loadSkills() : loadOps({ settle: true })).catch((err) => toast(err.message, "error"));
  });
  fill(saved);
  return el("div", { class: "sharing" }, now, form);
}

/** Where a plan step's approval to share `k` beyond its scope may widen the scope for good: its
 * peer (@name), and each squad of yours the peer is in (#name). */
function knowledgeWidenTargets(k) {
  const squads = (state.squads ?? []).filter((s) => !s.built_in && (s.members ?? []).some((m) => m.name === k.peer));
  return [`@${k.peer}`, ...squads.map((s) => `#${s.name}`)];
}

/** What an answer to a share of `k` did, for its toast. */
function knowledgeAnswerText(k, answer) {
  const what = `${k.kind} ${k.name} with ${k.peer}`;
  if (answer.share) {
    return answer.widened ? `Shared ${what}: its scope is now ${sharingScopeWords(answer.widened)}` : `Shared ${what} this once`;
  }
  return answer.stop ? `Refused to share ${what}: step ${k.step} stops` : `Refused to share ${what}: step ${k.step} runs without it`;
}

/** Approval `a`, a plan step's to take a topic or skill of yours to a peer beyond its sharing
 * scope (`a.knowledge`), as Waiting for your approval shows it: what it is by its name, scope,
 * size and hash, the peer, the step and why, never its text. Share once, or share and widen its
 * scope for good to the peer or one of its squads; or refuse, and the step runs without it or
 * stops (asked first). While an answer is sent its button says so; a refusal of the answer
 * shows inline, in the agent's words. */
function knowledgeApprovalItem(a) {
  const k = a.knowledge;
  const kind = k.kind === "skill" ? "Skill" : "Topic";
  const widen = el("select", { id: `knowledge-widen-${a.id}`, "aria-describedby": `knowledge-widen-${a.id}-hint` },
    el("option", { value: "", text: "Unchanged: share it this once" }),
    ...knowledgeWidenTargets(k).map((to) => el("option", { value: to, text: `Widened for good to ${to}` })));
  const error = el("p", { class: "form-error", role: "alert" });
  const share = el("button", { type: "button", class: "btn primary small", text: "Share once" });
  const without = el("button", { type: "button", class: "btn small", text: "Refuse and run without it" });
  const stop = el("button", { type: "button", class: "btn small danger", text: "Refuse and stop step" });
  const buttons = [share, without, stop];
  widen.addEventListener("change", () => {
    share.textContent = widen.value ? "Share and widen scope" : "Share once";
  });
  const send = async (button, body, busy) => {
    if (buttons.some(buttonBusy)) return;
    error.textContent = "";
    const restore = markBusy(button, busy);
    const release = holdButtons(buttons.filter((b) => b !== button));
    try {
      const res = await api(`/api/knowledge/approvals/${a.id}`, { method: "POST", body: JSON.stringify(body) });
      restore();
      // Answered: nothing more to press here until the card goes.
      holdButtons([button]);
      toast(knowledgeAnswerText(k, res.answer));
    } catch (err) {
      restore();
      release();
      error.textContent = err.message;
      if (focusLost()) button.focus();
    }
  };
  share.addEventListener("click", () => send(share, widen.value ? { share: true, widen: widen.value } : { share: true },
    "Sharing…"));
  without.addEventListener("click", () => send(without, { share: false }, "Refusing…"));
  stop.addEventListener("click", async () => {
    if (buttons.some(buttonBusy)) return;
    const ok = await confirmDialog({
      title: `Stop step ${k.step}?`,
      body: `You refuse to share ${k.kind} ${k.name} with ${k.peer}, and step ${k.step} of run ${k.run} fails, saying so: the steps that need it don't run. Nothing of the ${k.kind} goes to ${k.peer}.`,
      confirm: "Stop step", danger: true, irreversible: true,
    });
    if (ok) await send(stop, { share: false, stop: true }, "Stopping…");
  });
  return el("li", { class: "task approval knowledge-approval" },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", text: a.title }),
      statusNode("needs_you")),
    el("dl", { class: "facts knowledge-facts" },
      el("dt", { text: kind }), el("dd", { class: "mono", text: k.name }),
      el("dt", { text: "Its scope" }), el("dd", { text: sharingScopeWords(k.scope) }),
      el("dt", { text: "Size" }), el("dd", { text: knowledgeChars(k.chars) }),
      el("dt", { text: "SHA-256" }), el("dd", { class: "mono", text: k.sha256 }),
      el("dt", { text: "Peer" }), el("dd", { text: k.peer }),
      el("dt", { text: "Step" }), el("dd", { text: `${k.step} of run ${k.run}` }),
      el("dt", { text: "Why" }), el("dd", { text: k.why })),
    el("p", {
      class: "muted small",
      text: `Its text isn't shown here: open ${k.kind} ${k.name} under Knowledge${k.kind === "skill" ? " › Skills" : ""} to read it.`,
    }),
    el("div", { class: "field" },
      el("label", { for: widen.id, text: "Its scope after sharing" }),
      widen,
      el("p", {
        class: "muted small", id: `${widen.id}-hint`,
        text: "Widened for good, later plan steps share it with them without asking you.",
      })),
    error,
    el("div", { class: "approval-actions" }, ...buttons));
}

/** Loads the knowledge other people's agents sent with their tasks here, waiting for you to
 * keep it or not, into the Knowledge section; a failure shows there, in the agent's words. */
async function loadReceivedKnowledge() {
  const error = $("#kb-received-error");
  let res;
  try {
    res = await api("/api/knowledge/received");
  } catch (err) {
    error.textContent = `What other people's agents shared here can't be read: ${err.message}`;
    $("#kb-received").hidden = false;
    return;
  }
  error.textContent = "";
  renderReceivedKnowledge(res.received);
}

/** Shows `received` (as GET /api/knowledge/received lists it) under Knowledge: rows still
 * waiting stay as they were, keeping what was checked and typed, those gone go, and new ones are
 * added; once the section has shown them before, a toast says who shared the new ones. */
function renderReceivedKnowledge(received) {
  const box = $("#kb-received");
  const list = $("#kb-received-list");
  const ids = new Set(received.map((r) => String(r.id)));
  for (const row of [...list.children]) if (!ids.has(row.dataset.received)) row.remove();
  const shown = new Set([...list.children].map((row) => row.dataset.received));
  const fresh = received.filter((r) => !shown.has(String(r.id)));
  for (const r of fresh) list.append(receivedKnowledgeRow(r));
  $("#kb-received-h").textContent = received.length ? `Shared with this agent (${received.length})` : "Shared with this agent";
  box.hidden = !received.length && !$("#kb-received-error").textContent;
  if (box.dataset.loaded && fresh.length) {
    toast(`${andList.format([...new Set(fresh.map((r) => r.from))])} shared knowledge with this agent: keep it or not under Knowledge`);
  }
  box.dataset.loaded = "true";
}

/** The row of `r`, knowledge another person's agent sent with its task here: each topic or
 * skill by its name, size and hash, never its text; Keep for each topic whose text came as its
 * hash says, under the name you give it; the lesson this agent's memory held back from the task,
 * if it holds one. Keep selected keeps what is checked, asking first before it replaces a topic
 * of yours; Keep nothing drops it all. Either says so while it runs, and a refusal shows inline
 * in the agent's words, keeping what was checked and typed. */
function receivedKnowledgeRow(r) {
  const base = `kb-received-${r.id}`;
  const picks = [];
  const parts = r.parts.map((p, i) => {
    const facts = `${knowledgeChars(p.chars)}, SHA-256 ${p.sha256.slice(0, 12)}…`;
    if (p.kind !== "topic" || !p.keepable) {
      const why = p.kind === "topic"
        ? "its text didn't come as its hash says, so it can't be kept"
        : "only its task follows it: skills aren't kept";
      return el("li", { class: "muted small", text: `${p.kind === "topic" ? "Topic" : "Skill"} ${p.name} (${facts}): ${why}.` });
    }
    const id = `${base}-${i}`;
    const box = el("input", { type: "checkbox", id, "aria-describedby": `${id}-facts` });
    const as = el("input", {
      type: "text", id: `${id}-as`, value: p.name, maxlength: "64", spellcheck: "false", autocomplete: "off",
      "aria-describedby": `${id}-as-hint`,
    });
    as.addEventListener("input", () => as.removeAttribute("aria-invalid"));
    picks.push({ part: p, box, as });
    return el("li", { class: "kb-received-part" },
      el("label", { class: "check", for: id }, box, el("span", { text: `Keep topic ${p.name}` })),
      el("p", { class: "muted small", id: `${id}-facts`, text: facts }),
      el("div", { class: "field" },
        el("label", { for: as.id, text: "As your topic" }),
        as,
        el("p", { class: "muted small", id: `${id}-as-hint`, text: "A topic of yours by that name is replaced, once you say so." })));
  });
  const learn = r.lesson ? el("input", { type: "checkbox", id: `${base}-learn`, "aria-describedby": `${base}-learn-hint` }) : null;
  const error = el("p", { class: "form-error", role: "alert" });
  const drop = el("button", { type: "button", class: "btn small", text: "Keep nothing" });
  const keep = el("button", { type: "submit", class: "btn small primary", text: "Keep selected", hidden: !picks.length && !learn });
  const busy = (on) => {
    keep.disabled = on;
    drop.disabled = on;
  };
  const form = el("form", { novalidate: true, "aria-label": `What to keep of what ${r.from}'s agent shared in task #${r.task_id}` },
    el("ul", { class: "kb-received-parts" }, ...parts),
    learn ? el("div", {},
      el("label", { class: "check", for: learn.id }, learn, el("span", { text: `Let this agent's memory learn from task #${r.task_id}` })),
      el("p", { class: "muted small", id: `${base}-learn-hint`, text: "Its memory held back the lesson of that task, which carried this knowledge." })) : null,
    error,
    el("div", { class: "form-actions" }, drop, keep));
  const row = el("li", { class: "kb-received-item", "data-received": String(r.id) },
    el("div", { class: "task-top" },
      el("span", { class: "task-title", text: `From ${r.from} · task #${r.task_id}` }),
      el("span", { class: "task-meta", text: stamp(r.at_ms) })),
    form);
  /** It waits no more: its row goes (focus, if it was in the row, to the Knowledge section's
   * main action), and the section loads again, with any topic kept. */
  const gone = async () => {
    const had = row.contains(document.activeElement);
    row.remove();
    if (had) $("#kb-import-btn").focus();
    await loadOps({ settle: true }).catch((err) => toast(err.message, "error"));
  };
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    if (keep.disabled || keep.hidden) return;
    error.textContent = "";
    for (const p of picks) p.as.removeAttribute("aria-invalid");
    const chosen = picks.filter((p) => p.box.checked);
    if (!chosen.length && !learn?.checked) {
      error.textContent = "Check what to keep, or choose Keep nothing.";
      (picks[0]?.box ?? learn).focus();
      return;
    }
    const names = chosen.map((p) => p.as.value.trim());
    const invalid = chosen.find((p, i) => !/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/.test(names[i]));
    const twice = chosen.find((p, i) => names.indexOf(names[i]) !== i);
    const bad = invalid ?? twice;
    if (bad) {
      error.textContent = invalid
        ? "Name the topic with letters, digits, '-', '_' and '.' (not starting with '.')."
        : "Give each topic its own name.";
      bad.as.setAttribute("aria-invalid", "true");
      bad.as.focus();
      return;
    }
    const replaced = names.filter((n) => (state.knowledge ?? []).some((k) => k.name === n));
    if (replaced.length) {
      const one = replaced.length === 1;
      const ok = await confirmDialog({
        title: `Replace ${one ? "topic" : "topics"} ${andList.format(replaced)}?`,
        body: `Keeping what ${r.from}'s agent shared replaces your ${one ? "topic" : "topics"} of that name: ${one ? "its" : "their"} text is lost for good. Plan steps that use ${one ? "it" : "them"} get the shared text from then on.`,
        confirm: one ? "Replace topic" : "Replace topics", danger: true, irreversible: true,
      });
      if (!ok) return;
    }
    busy(true);
    keep.textContent = "Keeping…";
    try {
      const res = await api(`/api/knowledge/received/${r.id}`, {
        method: "POST",
        body: JSON.stringify({ save: chosen.map((p, i) => ({ name: p.part.name, as: names[i] })), learn: Boolean(learn?.checked) }),
      });
      keep.textContent = "Keep selected";
      toast(`Kept ${res.kept.join("; ")}`);
      await gone();
    } catch (err) {
      keep.textContent = "Keep selected";
      error.textContent = err.message;
      busy(false);
      if (focusLost()) keep.focus();
    }
  });
  drop.addEventListener("click", async () => {
    if (drop.disabled) return;
    error.textContent = "";
    busy(true);
    drop.textContent = "Dropping…";
    try {
      await api(`/api/knowledge/received/${r.id}`, { method: "DELETE" });
      drop.textContent = "Keep nothing";
      toast(`Kept nothing of what ${r.from}'s agent shared in task #${r.task_id}`);
      await gone();
    } catch (err) {
      drop.textContent = "Keep nothing";
      error.textContent = err.message;
      busy(false);
      if (focusLost()) drop.focus();
    }
  });
  return row;
}
