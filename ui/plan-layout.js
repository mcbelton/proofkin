// The plan view's layout (issue #1399): where a plan's steps, its parts and its arrows go,
// worked out in plain JavaScript with no DOM, apart from any drawing (docs/plan-layout.md
// says what it takes and what it gives). A plan is cut into parts: each pull request step
// with the steps that lead to it, in plan order, then the steps after the last pull request.
// In a part the steps go in layers, left to right by the longest path to each, the steps that
// can run at once stacked in their layer, and the layers wrap onto new rows like text: as many
// as fit the width at 100%. Only the arrows no other path implies are drawn (the transitive
// reduction of the after and apply links), solid where a step builds on the other's work and
// dotted where it only runs after it; the implied ones are counted and listed. Nothing is
// shrunk or cut: no text is under 12 px, each card is as tall as its wrapped text, and a long
// plan grows downward. Only a card's title can be held to a few lines, when the drawing asks
// (it shows the whole elsewhere): its last line then ends with "…". The Plans view (#1499,
// ui/plans-view.js) lays out its plans and its peers with it too: with `sideBySide`, the steps
// no links join sit side by side rather than stacked, and its cards have no kind line. A plan's
// card in Tasks (#4825) takes its columns and the lines between its chips from here too
// (cardGraph, cardLines, cardLinesOf and cardOthers), from the boxes the page measured.
"use strict";

const planLayout = (() => {
  /// Sizes, in CSS pixels at 100%.
  const SIZE = {
    pad: 16, // around the drawing; arrows that skip rows run down its left margin
    minW: 180, // a card's narrowest: a row holds as many layers as fit at this width
    maxW: 360, // a card's widest, in a plan of few layers
    gapX: 40, // between the layers of a row
    gapY: 12, // between the stacked cards of a layer
    gapRow: 40, // under each row of cards, where arrows go on to a later row
    gapHead: 24, // between a part's header and its first row
    gapPart: 12, // under a folded part's header
    cardX: 16, // where a card's text starts, after its status bar
    cardRight: 12, // the room right of a card's text
    cardY: 10, // above and below a card's text
    nameGap: 4, // between a card's name and its other lines
    statusIcon: 18, // where a card's status line starts after its text does: room for its icon
    headX: 36, // where a part header's text starts, after its fold chevron
    headRight: 12, // the room right of a part header's text
    headY: 8, // above and below a part header's text
  };
  /// The fonts of the text it lays out, none under 12 px: size, weight, monospace or not (a
  /// step's name is, as the plan writes it) and line height.
  const FONTS = {
    name: { size: 14, weight: 600, mono: true, lineHeight: 20 },
    title: { size: 13, weight: 400, mono: false, lineHeight: 18 },
    line: { size: 12, weight: 400, mono: false, lineHeight: 16 },
    part: { size: 14, weight: 600, mono: false, lineHeight: 20 },
    partLine: { size: 12, weight: 400, mono: false, lineHeight: 16 },
  };
  const KINDS = {
    model: "Model step",
    squad: "Squad step",
    approval: "Approval",
    pr: "Pull request step",
    team: "Team step",
    availability: "Availability step",
    workiq: "Microsoft 365 step",
  };
  /// The kinds of the Plans view's cards, which aren't a plan's steps: a plan, a wait no plan
  /// will meet and a peer. Their cards have no kind line: their own lines say what they are.
  const CARDS = new Set(["plan", "wait", "peer"]);
  const STATUSES = {
    waiting: "Waiting",
    running: "Running",
    paused: "Paused",
    done: "Done",
    failed: "Failed",
    skipped: "Skipped",
    cancelled: "Cancelled",
    resumed: "Resumed",
    timed_out: "Timed out",
    lost_contact: "Lost contact",
    needs_you: "Needs you",
    cancelling: "Cancelling…",
  };
  /// The statuses a part's header counts, in this order (any other after them), on a page
  /// without the one set (ui/app/12-status.js), whose order is worst first.
  const COUNTED = ["done", "running", "paused", "waiting", "failed", "skipped", "cancelled", "resumed"];
  /// The statuses of a step that is over here: a part of only these is finished.
  const ENDED = new Set(["done", "skipped", "cancelled", "resumed"]);
  /// The key of the part after the last pull request step (no step's name can be "*").
  const REST = "*";
  /// A word too long for its line breaks after one of these where it can.
  const BREAKS = new Set(["-", "_", ".", "/"]);

  /// The words `table` has for `key`, if any.
  const wordFor = (table, key) => (typeof key === "string" && Object.hasOwn(table, key) ? table[key] : null);

  /// The value of `key` in `choices` (a Map or a plain object), if it has one.
  function choiceOf(choices, key) {
    if (choices == null) return undefined;
    if (typeof choices.get === "function") return choices.get(key);
    return Object.hasOwn(choices, key) ? choices[key] : undefined;
  }

  /// "1", "1 and 2", "1, 2 and 3".
  const andList = (items) => (items.length > 1 ? `${items.slice(0, -1).join(", ")} and ${items.at(-1)}` : items.join(""));

  // ---------- text ----------

  /// `text` in lines no wider than `width` in `font`, by `measure(text, font)`: cut at spaces,
  /// and a word too long for a line after a -, _, . or / where it can, else where it must.
  /// Nothing is left out.
  function wrap(text, width, font, measure) {
    const fits = (s) => measure(s, font) <= width;
    const lines = [];
    let line = "";
    for (const word of String(text ?? "").split(/\s+/)) {
      if (!word) continue;
      const longer = line ? `${line} ${word}` : word;
      if (fits(longer)) {
        line = longer;
        continue;
      }
      if (line) lines.push(line);
      let rest = [...word];
      while (!fits(rest.join(""))) {
        const cut = breakAt(rest, width, font, measure);
        lines.push(rest.slice(0, cut).join(""));
        rest = rest.slice(cut);
      }
      line = rest.join("");
    }
    if (line) lines.push(line);
    return lines;
  }

  /// Where `chars`, a word too long for its line, breaks: after the last -, _, . or / of the
  /// most of it that fits, else after the most that fits (one character at least).
  function breakAt(chars, width, font, measure) {
    let most = 1;
    while (most < chars.length && measure(chars.slice(0, most + 1).join(""), font) <= width) most += 1;
    for (let i = most - 1; i > 0; i -= 1) if (BREAKS.has(chars[i])) return i + 1;
    return most;
  }

  /// The first `most` of `lines` (text wrapped to `width` in `font`), the last of them ending
  /// with "…" when more followed: as much of it as fits with the "…", cut after a word where it
  /// can. All of them when there are no more than `most`.
  function clamp(lines, most, width, font, measure) {
    if (!(most >= 1) || lines.length <= most) return lines;
    const kept = lines.slice(0, Math.floor(most));
    let last = kept.at(-1);
    while (last && measure(`${last}…`, font) > width) {
      const space = last.lastIndexOf(" ");
      last = space > 0 ? last.slice(0, space) : [...last].slice(0, -1).join("");
    }
    kept[kept.length - 1] = `${last.replace(/[\s,;:]+$/, "")}…`;
    return kept;
  }

  /// A line of text in a box: `x` and `top` (its line box's top) from the box's corner, `y`
  /// its baseline, `maxWidth` the width it was wrapped to, and its font.
  function textLine(text, role, font, x, top, maxWidth) {
    return {
      text,
      role,
      x,
      top,
      y: Math.round((top + (font.lineHeight - font.size) / 2 + font.size * 0.8) * 10) / 10,
      maxWidth,
      size: font.size,
      weight: font.weight,
      mono: font.mono,
      lineHeight: font.lineHeight,
    };
  }

  /// `blocks` ({ role, font, text, indent, most, space }) one under another from `top`, each
  /// wrapped to `width` less its indent, on `most` lines at most (all it needs without), with
  /// `gap` after the first: their lines, and where the last one ends. A block with `space`
  /// holds no text: it is a line of that height, with no words, room for the drawing's own.
  function textBox(blocks, x, top, width, gap, measure) {
    const lines = [];
    let at = top;
    blocks.forEach((b, i) => {
      if (i === 1) at += gap;
      const indent = b.indent ?? 0;
      const room = width - indent;
      if (b.space > 0) {
        lines.push({ ...textLine("", b.role, b.font, x + indent, at, room), y: at, lineHeight: b.space, space: true });
        at += b.space;
        return;
      }
      for (const text of clamp(wrap(b.text, room, b.font, measure), b.most, room, b.font, measure)) {
        lines.push(textLine(text, b.role, b.font, x + indent, at, room));
        at += b.font.lineHeight;
      }
    });
    return { lines, bottom: at };
  }

  /// What step `s`'s card says, wrapped to its width `w`: its name, its title (on `titleLines`
  /// lines at most), its kind and who runs it (the Plans view's cards have no kind line), its
  /// status (after room for its icon: its own words, else the status's) and the caller's own
  /// lines (an indented one starts where the status's words do, and one with `space` is room
  /// of that height for the drawing's own); and how tall that makes the card.
  function cardText(s, w, measure, titleLines) {
    const blocks = [
      { role: "name", font: FONTS.name, text: s.id },
      s.title && s.title !== s.id ? { role: "title", font: FONTS.title, text: s.title, most: titleLines } : null,
      CARDS.has(s.kind) ? null : { role: "kind", font: FONTS.line, text: s.who ? `${KINDS[s.kind]} · ${s.who}` : KINDS[s.kind] },
      s.status ? {
        role: "status", font: FONTS.line, text: s.statusText || (wordFor(STATUSES, s.status) ?? String(s.status)), indent: SIZE.statusIcon,
      } : null,
      ...s.lines.map((line) => ({
        role: line.role, font: FONTS.line, text: line.text, indent: line.indent ? SIZE.statusIcon : 0, space: line.space,
      })),
    ].filter(Boolean);
    const box = textBox(blocks, SIZE.cardX, SIZE.cardY, w - SIZE.cardX - SIZE.cardRight, SIZE.nameGap, measure);
    return { lines: box.lines, h: box.bottom + SIZE.cardY };
  }

  /// The header of part `p` of `count`, `w` wide: its name, then how many steps it has, the
  /// parts it runs after and where its steps are (done, running, ...), wrapped, or the lines
  /// `heading` gives for it instead; its height, and what it says in one line (its accessible
  /// name).
  function partHeader(p, count, w, steps, measure, heading) {
    let said = [];
    if (heading) {
      const own = heading({ key: p.key, number: p.number, count, pr: p.pr, members: [...p.members], after: [...p.after], state: p.state });
      said = Array.from(own ?? []).filter(Boolean)
        .map((b) => ({ role: String(b.role ?? "line"), text: String(b.text ?? "").trim() }))
        .filter((b) => b.text);
    }
    if (!said.length) {
      const ends = p.pr == null ? "after the last pull request" : `pull request ${steps[p.pr].id}`;
      const name = `Part ${p.number} of ${count} · ${ends}`;
      const tally = new Map();
      for (const v of p.members) {
        const status = steps[v].status;
        if (status) tally.set(status, (tally.get(status) ?? 0) + 1);
      }
      const known = typeof statusSet === "function" ? statusSet().map((s) => s.key) : COUNTED;
      const order = [...known.filter((s) => tally.has(s)), ...[...tally.keys()].filter((s) => !known.includes(s))];
      // Worst first, in words, as every roll-up of statuses (ui/app/12-status.js).
      const counted = (s) => (typeof statusCounted === "function" && known.includes(s) ? statusCounted(s, tally.get(s)) : `${tally.get(s)} ${s}`);
      const summary = [
        `${p.members.length} step${p.members.length === 1 ? "" : "s"}`,
        p.after.length ? `after part${p.after.length === 1 ? "" : "s"} ${andList(p.after)}` : "",
        order.map(counted).join(", "),
      ].filter(Boolean).join(" · ");
      said = [{ role: "name", text: name }, { role: "summary", text: summary }];
    }
    const box = textBox(said.map((b, i) => ({ role: b.role, font: i ? FONTS.partLine : FONTS.part, text: b.text })),
      SIZE.headX, SIZE.headY, w - SIZE.headX - SIZE.headRight, 0, measure);
    const [first, ...rest] = said.map((b) => b.text);
    return { h: box.bottom + SIZE.headY, lines: box.lines, label: rest.length ? `${first}: ${rest.join(" · ")}` : first };
  }

  // ---------- the steps, their links and their parts ----------

  /// The steps as the layout reads them, in plan order. `statuses` (by step name) or a step's
  /// own `status` says where it is, and `statusText` what its status line says; `pr` (or kind
  /// "pr") marks a pull request step; `apply` is the step whose work it builds on, or a list of
  /// them for a fan-in (#2309). A line of its card is a string or { text, role, indent,
  /// space }: one with `space` (px) holds no text, only room for the drawing's own.
  function readSteps(list, statuses) {
    return Array.from(list ?? [], (s, index) => {
      const id = String(s.id ?? `step${index + 1}`);
      const pr = Boolean(s.pr) || s.kind === "pr";
      const space = (line) => (Number.isFinite(line.space) && line.space > 0 ? line.space : 0);
      return {
        index,
        id,
        title: String(s.title ?? "").trim(),
        kind: pr ? "pr" : (wordFor(KINDS, s.kind) || CARDS.has(s.kind)) ? s.kind : "model",
        who: String(s.who ?? "").trim(),
        pr,
        after: [...new Set(Array.from(s.after ?? [], String))],
        apply: [...new Set([].concat(s.apply ?? []).filter((name) => name != null && name !== "").map(String))],
        status: choiceOf(statuses, id) || s.status || null,
        statusText: String(s.statusText ?? "").trim(),
        lines: Array.from(s.lines ?? [], (line) => (line !== null && typeof line === "object"
          ? { text: String(line.text ?? ""), role: String(line.role ?? "line"), indent: Boolean(line.indent), space: space(line) }
          : { text: String(line ?? ""), role: "line", indent: false, space: 0 })).filter((line) => line.space || line.text.trim()),
      };
    });
  }

  /// Each link between two steps: `to` runs after `from`, by its after or its apply (one link,
  /// of kind "apply", whether or not after names it too; a fan-in has one from each step it
  /// applies). A name that is no step's, or the step's own, links nothing; a name two steps
  /// have is the first one's.
  function readLinks(steps) {
    const first = new Map();
    for (const s of steps) if (!first.has(s.id)) first.set(s.id, s.index);
    const links = [];
    for (const s of steps) {
      const kinds = new Map(s.after.map((name) => [name, "after"]));
      for (const name of s.apply) kinds.set(name, "apply");
      for (const [name, kind] of kinds) {
        const from = first.get(name);
        if (from !== undefined && from !== s.index) links.push({ from, to: s.index, kind });
      }
    }
    return links;
  }

  /// `links` split into those of a graph without cycles and those that close one: a cycle (the
  /// plan check refuses one) is cut where it closes, going through the steps in plan order.
  function cutCycles(n, links) {
    const out = Array.from({ length: n }, () => []);
    links.forEach((l, k) => out[l.from].push(k));
    const seen = new Array(n).fill(0);
    const closing = new Set();
    const visit = (v) => {
      seen[v] = 1;
      for (const k of out[v]) {
        const w = links[k].to;
        if (seen[w] === 1) closing.add(k);
        else if (seen[w] === 0) visit(w);
      }
      seen[v] = 2;
    };
    for (let v = 0; v < n; v += 1) if (seen[v] === 0) visit(v);
    return { dag: links.filter((_, k) => !closing.has(k)), back: links.filter((_, k) => closing.has(k)) };
  }

  /// The links no other path implies (the transitive reduction), and those another path does.
  function reduce(n, dag) {
    const next = Array.from({ length: n }, () => new Set());
    for (const l of dag) next[l.from].add(l.to);
    const reach = new Array(n).fill(null);
    const reachOf = (v) => {
      if (!reach[v]) {
        const all = new Set();
        for (const w of next[v]) {
          all.add(w);
          for (const x of reachOf(w)) all.add(x);
        }
        reach[v] = all;
      }
      return reach[v];
    };
    const needed = [];
    const implied = [];
    for (const l of dag) {
      const other = [...next[l.from]].some((w) => w !== l.to && reachOf(w).has(l.to));
      if (other) implied.push(l);
      else needed.push(l);
    }
    return { needed, implied };
  }

  /// The steps between `from` and `to` on the shortest path of drawn arrows (`next`: the
  /// steps each step's arrows go to, in plan order), the first in plan order of those as short.
  function through(from, to, next) {
    const prev = new Map([[from, null]]);
    const queue = [from];
    for (let i = 0; i < queue.length && !prev.has(to); i += 1) {
      for (const w of next[queue[i]]) {
        if (!prev.has(w)) {
          prev.set(w, queue[i]);
          queue.push(w);
        }
      }
    }
    const path = [];
    for (let v = prev.get(to); v != null && v !== from; v = prev.get(v)) path.unshift(v);
    return path;
  }

  /// The plan's parts in order: each pull request step, in plan order, with the steps that
  /// lead to it and aren't in an earlier part; then the steps that lead to no pull request
  /// step (those after the last one). With each step's part.
  function readParts(steps, before) {
    const partOf = steps.map(() => -1);
    const parts = [];
    for (const s of steps) {
      if (!s.pr || partOf[s.index] !== -1) continue;
      const k = parts.length;
      partOf[s.index] = k;
      const todo = [s.index];
      while (todo.length) {
        for (const u of before[todo.pop()]) {
          if (partOf[u] === -1) {
            partOf[u] = k;
            todo.push(u);
          }
        }
      }
      parts.push({ key: s.id, pr: s.index });
    }
    if (partOf.includes(-1)) {
      for (const s of steps) if (partOf[s.index] === -1) partOf[s.index] = parts.length;
      parts.push({ key: REST, pr: null });
    }
    parts.forEach((p, k) => {
      p.members = steps.filter((s) => partOf[s.index] === k).map((s) => s.index);
    });
    return { parts, partOf };
  }

  /// Where part `members` of a running plan is: "done" when all its steps are over, "waiting"
  /// when none has started, else "active".
  function stateOf(members, steps) {
    const statuses = members.map((v) => steps[v].status);
    if (statuses.every((s) => ENDED.has(s))) return "done";
    if (statuses.every((s) => !s || s === "waiting")) return "waiting";
    return "active";
  }

  /// Part `k`'s layers, left to right: each of its steps in the layer after the longest path
  /// to it inside the part; in a layer, the steps in the order of the steps they run after (so
  /// arrows cross less), else in plan order. Each of `groups` (the part's steps in groups, by
  /// default one) gets layers of its own, the groups one after another.
  function readLayers(members, before, partOf, k, groups = [members]) {
    const layerOf = new Map();
    const layer = (v) => {
      if (!layerOf.has(v)) {
        let l = 0;
        for (const u of before[v]) if (partOf[u] === k) l = Math.max(l, layer(u) + 1);
        layerOf.set(v, l);
      }
      return layerOf.get(v);
    };
    const columns = [];
    for (const group of groups) {
      const own = [];
      for (const v of group) (own[layer(v)] ??= []).push(v);
      for (let l = 0; l < own.length; l += 1) own[l] ??= [];
      columns.push(...own);
    }
    const stackOf = new Map();
    columns.forEach((column, l) => {
      if (l > 0) {
        const key = new Map(column.map((v) => {
          const from = before[v].filter((u) => stackOf.has(u));
          return [v, from.length ? from.reduce((sum, u) => sum + stackOf.get(u), 0) / from.length : 0];
        }));
        column.sort((a, b) => key.get(a) - key.get(b) || a - b);
      }
      column.forEach((v, i) => stackOf.set(v, i));
    });
    return columns;
  }

  /// `members` (a part's steps, in plan order) in groups no link (of `links`) joins to each
  /// other, each in plan order, the groups in the order of their first step.
  function groupsOf(members, links) {
    const root = new Map(members.map((v) => [v, v]));
    const find = (v) => {
      let r = v;
      while (root.get(r) !== r) r = root.get(r);
      return r;
    };
    for (const l of links) if (root.has(l.from) && root.has(l.to)) root.set(find(l.from), find(l.to));
    const groups = new Map();
    for (const v of members) {
      const r = find(v);
      if (!groups.has(r)) groups.set(r, []);
      groups.get(r).push(v);
    }
    return [...groups.values()];
  }

  // ---------- the layout ----------

  /// Points [x, y] as { x, y }, without repeats or points in the middle of a straight run.
  function simplify(points) {
    const out = [];
    for (const [x, y] of points) {
      const last = out.at(-1);
      if (!last || last.x !== x || last.y !== y) out.push({ x, y });
    }
    for (let i = out.length - 2; i > 0; i -= 1) {
      const [a, b, c] = [out[i - 1], out[i], out[i + 1]];
      if ((a.x === b.x && b.x === c.x) || (a.y === b.y && b.y === c.y)) out.splice(i, 1);
    }
    return out;
  }

  /// Points { x, y } as an SVG path of straight lines.
  const pathOf = (points) => points.map((pt, i) => `${i ? "L" : "M"}${pt.x} ${pt.y}`).join(" ");

  /// Lays out plan `list` ([{ id, title, kind, who, after, apply, pr, status, statusText,
  /// lines }], in plan order; `apply` one step's name, or a list for a fan-in) for a view
  /// `width` CSS pixels wide. `measure(text, font)` is the width of `text` in `font` ({ size,
  /// weight, mono }) in CSS pixels, as the drawing measures it; `status` maps step names to
  /// their statuses where the steps don't carry their own;
  /// `open` maps a part's key to true or false where the user opened or folded it; `expandAll`
  /// opens the others; `heading(part)` gives a part header's lines in the drawing's own words;
  /// `titleLines` is the most lines a card's title takes (all it needs by default); with
  /// `sideBySide` (the Plans view's), the steps of a part no links join get layers of their
  /// own, one group after another, so that they sit side by side rather than stacked.
  /// What it gives is in docs/plan-layout.md.
  function layout(list, {
    width, measure, status = null, open = null, expandAll = false, heading = null, titleLines = Infinity, sideBySide = false,
  } = {}) {
    if (typeof measure !== "function") {
      throw new TypeError("planLayout.layout needs measure(text, font), a text's width in CSS pixels");
    }
    if (!(Number.isFinite(width) && width > 0)) {
      throw new TypeError(`planLayout.layout needs the view's width in CSS pixels, not ${width}`);
    }
    const steps = readSteps(list, status);
    const links = readLinks(steps);
    const { dag, back } = cutCycles(steps.length, links);
    const { needed, implied } = reduce(steps.length, dag);
    const inPlanOrder = (a, b) => a.to - b.to || a.from - b.from;
    needed.sort(inPlanOrder);
    implied.sort(inPlanOrder);
    const before = steps.map(() => []);
    for (const l of dag) before[l.to].push(l.from);
    const { parts, partOf } = readParts(steps, before);
    const several = parts.length > 1;
    const live = steps.some((s) => s.status);
    parts.forEach((p, k) => {
      p.number = k + 1;
      p.columns = readLayers(p.members, before, partOf, k, sideBySide ? groupsOf(p.members, links) : undefined);
      const from = p.members.flatMap((v) => before[v]).filter((u) => partOf[u] !== k);
      p.after = [...new Set(from.map((u) => partOf[u] + 1))].sort((a, b) => a - b);
      p.state = live ? stateOf(p.members, steps) : null;
    });
    // A running plan is in its first part that isn't finished, even before a step of it starts.
    const current = parts.find((p) => p.state !== "done");
    if (live && current?.state === "waiting") current.state = "active";
    for (const p of parts) {
      const chosen = several ? choiceOf(open, p.key) : undefined;
      p.chosen = chosen == null ? null : Boolean(chosen);
      // One part has no header to fold it by. A plan that isn't running has every part open.
      p.open = !several || (p.chosen ?? (expandAll || !live || p.state === "active"));
    }

    // As many layers in a row as fit at a card's narrowest; the cards share the row's width.
    const most = Math.max(1, ...parts.map((p) => p.columns.length));
    const room = Math.max(width - 2 * SIZE.pad, SIZE.minW);
    const perRow = Math.min(most, Math.max(1, Math.floor((room + SIZE.gapX) / (SIZE.minW + SIZE.gapX))));
    const cardW = Math.min(SIZE.maxW, Math.floor((room - (perRow - 1) * SIZE.gapX) / perRow));
    const canvasW = Math.max(width, 2 * SIZE.pad + perRow * cardW + (perRow - 1) * SIZE.gapX);
    const slotX = (slot) => SIZE.pad + slot * (cardW + SIZE.gapX);
    const cards = [];
    const rows = [];
    const placed = new Map();
    let y = SIZE.pad;
    let bottom = SIZE.pad;
    for (const p of parts) {
      p.y = y;
      p.header = null;
      let end = y;
      if (several) {
        const head = partHeader(p, parts.length, canvasW - 2 * SIZE.pad, steps, measure, heading);
        p.header = { x: SIZE.pad, y, w: canvasW - 2 * SIZE.pad, h: head.h, lines: head.lines, label: head.label };
        end = y + head.h;
        bottom = Math.max(bottom, end);
        y = end + (p.open ? SIZE.gapHead : SIZE.gapPart);
      }
      for (let first = 0; p.open && first < p.columns.length; first += perRow) {
        // A row's `above` and `below` are the middles of the gaps over and under it.
        const row = { part: p.number, top: y, bottom: y, above: y - (first > 0 || !several ? SIZE.gapRow : SIZE.gapHead) / 2 };
        p.columns.slice(first, first + perRow).forEach((column, slot) => {
          let at = y;
          column.forEach((v, stack) => {
            const s = steps[v];
            const text = cardText(s, cardW, measure, titleLines);
            const card = {
              id: s.id,
              index: v,
              part: p.number,
              layer: first + slot,
              stack,
              row: rows.length,
              slot,
              x: slotX(slot),
              y: at,
              w: cardW,
              h: text.h,
              kind: s.kind,
              status: s.status,
              lines: text.lines,
            };
            cards.push(card);
            placed.set(v, { card, first: stack === 0, last: stack === column.length - 1 });
            at += text.h + SIZE.gapY;
          });
          row.bottom = Math.max(row.bottom, at - SIZE.gapY);
        });
        row.below = row.bottom + SIZE.gapRow / 2;
        rows.push(row);
        end = row.bottom;
        bottom = Math.max(bottom, row.below);
        y = row.bottom + SIZE.gapRow;
      }
      p.h = end - p.y;
    }

    // Arrows go in straight lines across and down, through the gaps between cards only.
    const gutter = SIZE.pad / 2;
    const rightOf = (slot) => Math.min(slotX(slot) + cardW + SIZE.gapX / 2, canvasW - gutter);
    const leftOf = (slot) => (slot === 0 ? gutter : slotX(slot) - SIZE.gapX / 2);
    /// From placed card `a` to placed card `b`, of a later layer or part: in a row, from the
    /// one's right side to the other's left, under the row when layers lie between them; to a
    /// later row, from the one's bottom to the other's top, down the drawing's left margin when
    /// rows or a part's header lie between them.
    const route = (a, b) => {
      const [s, t] = [a.card, b.card];
      const [sx, sy, tx, ty] = [s.x + s.w / 2, s.y + s.h / 2, t.x + t.w / 2, t.y + t.h / 2];
      if (s.row === t.row) {
        if (t.slot === s.slot + 1) {
          const mid = s.x + s.w + SIZE.gapX / 2;
          return [[s.x + s.w, sy], [mid, sy], [mid, ty], [t.x, ty]];
        }
        const [out, into, under] = [rightOf(s.slot), leftOf(t.slot), rows[s.row].below];
        return [[s.x + s.w, sy], [out, sy], [out, under], [into, under], [into, ty], [t.x, ty]];
      }
      const [under, over] = [rows[s.row].below, rows[t.row].above];
      const points = [[sx, s.y + s.h]];
      if (a.last) points.push([sx, under]);
      else {
        const gap = s.y + s.h + SIZE.gapY / 2;
        points.push([sx, gap], [rightOf(s.slot), gap], [rightOf(s.slot), under]);
      }
      if (t.row !== s.row + 1 || rows[t.row].part !== rows[s.row].part) points.push([gutter, under], [gutter, over]);
      if (b.first) points.push([tx, over]);
      else {
        const gap = t.y - SIZE.gapY / 2;
        points.push([leftOf(t.slot), over], [leftOf(t.slot), gap], [tx, gap]);
      }
      points.push([tx, t.y]);
      return points;
    };
    const outs = new Map();
    const ins = new Map();
    const arrows = needed.map((l) => {
      const [a, b] = [placed.get(l.from), placed.get(l.to)];
      const cross = partOf[l.from] !== partOf[l.to];
      const arrow = {
        from: steps[l.from].id,
        to: steps[l.to].id,
        kind: l.kind,
        style: l.kind === "apply" ? "solid" : "dotted",
        cross,
        wrap: false,
        leaves: null,
        enters: null,
        points: null,
        d: null,
      };
      // An arrow into or out of a folded part isn't drawn.
      if (!a || !b) return arrow;
      const inRow = a.card.row === b.card.row;
      const points = simplify(route(a, b));
      (outs.get(l.from) ?? outs.set(l.from, []).get(l.from)).push(b.card);
      (ins.get(l.to) ?? ins.set(l.to, []).get(l.to)).push(a.card);
      return Object.assign(arrow, {
        wrap: !inRow && !cross,
        leaves: inRow ? "right" : "bottom",
        enters: inRow ? "left" : "top",
        points,
        d: pathOf(points),
      });
    });

    // The implied links, each with the path of drawn arrows that implies it, and routed as an
    // arrow would be, to draw while its step is hovered or focused or every one is shown.
    const next = steps.map(() => []);
    for (const l of needed) next[l.from].push(l.to);
    for (const targets of next) targets.sort((a, b) => a - b);
    const hidden = implied.map((l) => {
      const [from, to] = [steps[l.from].id, steps[l.to].id];
      const via = through(l.from, l.to, next).map((v) => steps[v].id);
      const what = l.kind === "apply" ? `${to} builds on ${from}'s work` : `${to} runs after ${from}`;
      return { from, to, kind: l.kind, via, text: `${what}: implied by ${[from, ...via, to].join(" → ")}` };
    });
    const impliedArrows = implied.map((l, i) => {
      const [a, b] = [placed.get(l.from), placed.get(l.to)];
      const points = a && b ? simplify(route(a, b)) : null;
      return { from: hidden[i].from, to: hidden[i].to, kind: l.kind, points, d: points ? pathOf(points) : null };
    });

    // The keys: Right along a drawn arrow, Left back along one (the nearest layer, then the
    // nearest in its stack), Down and Up in the step's stack.
    const nearest = (candidates, c, sign) => [...candidates].sort((p, q) => sign * (p.part - q.part) || sign * (p.layer - q.layer)
      || Math.abs(p.stack - c.stack) - Math.abs(q.stack - c.stack) || p.stack - q.stack || p.index - q.index)[0] ?? null;
    for (const c of cards) {
      const column = parts[c.part - 1].columns[c.layer];
      c.keys = {
        ArrowRight: nearest(outs.get(c.index) ?? [], c, 1)?.id ?? null,
        ArrowLeft: nearest(ins.get(c.index) ?? [], c, -1)?.id ?? null,
        ArrowDown: c.stack + 1 < column.length ? steps[column[c.stack + 1]].id : null,
        ArrowUp: c.stack > 0 ? steps[column[c.stack - 1]].id : null,
      };
      c.implied = hidden.filter((_, i) => implied[i].from === c.index || implied[i].to === c.index);
    }
    // Tab: each part's header, then its steps in plan order.
    cards.sort((a, b) => a.part - b.part || a.index - b.index);
    const tabOrder = parts.flatMap((p) => [
      ...(p.header ? [{ type: "part", key: p.key }] : []),
      ...(p.open ? p.members.map((v) => ({ type: "step", id: steps[v].id })) : []),
    ]);
    return {
      width: canvasW,
      height: bottom + SIZE.pad,
      scale: 1,
      columns: perRow,
      cardWidth: cardW,
      parts: parts.map((p) => ({
        key: p.key,
        number: p.number,
        pr: p.pr == null ? null : steps[p.pr].id,
        steps: p.members.map((v) => steps[v].id),
        layers: p.columns.map((column) => column.map((v) => steps[v].id)),
        after: p.after,
        state: p.state,
        open: p.open,
        chosen: p.chosen,
        header: p.header,
        y: p.y,
        h: p.h,
      })),
      cards,
      arrows,
      implied: hidden,
      impliedArrows,
      impliedText: hidden.length ? `${hidden.length} implied arrow${hidden.length === 1 ? "" : "s"} hidden` : "",
      back: back.map((l) => ({ from: steps[l.from].id, to: steps[l.to].id, kind: l.kind })),
      tabOrder,
      first: cards[0]?.id ?? null,
      last: cards.at(-1)?.id ?? null,
    };
  }

  // ---------- the lines on a plan's card in Tasks ----------

  /// The card's distances, in CSS pixels.
  const LINES = {
    radius: 8, // a corner's, where there is room for it
    lane: 8, // between lines side by side in a gap between columns, where there is room for it
    pass: 5, // between lines side by side past a column
    clear: 3, // between a line and the chips it goes between
    edge: 8, // between a line over or under a column and the column
    close: 3, // lines nearer than this look like one
    port: 6, // how far from its middle a line enters a chip whose middle another line needs
  };

  const clamped = (v, lo, hi) => Math.min(Math.max(v, lo), hi);
  const mean = (list) => list.reduce((sum, v) => sum + v, 0) / list.length;
  const hundredth = (v) => Math.round(v * 100) / 100;

  /// The columns of the card of plan `list` ([{ id, after, status }], in plan order), left to
  /// right, each its steps' names top to bottom, and its connections: { from, to, state } for
  /// each `after` no longer way implies. A connection is "done" once the step it leaves passed,
  /// "running" while that runs, else "waiting".
  function cardGraph(list) {
    const steps = readSteps(Array.from(list ?? [], ({ id, after, status }) => ({ id, after, status })), null);
    const { dag } = cutCycles(steps.length, readLinks(steps));
    const { needed } = reduce(steps.length, dag);
    needed.sort((a, b) => a.to - b.to || a.from - b.from);
    const before = steps.map(() => []);
    for (const l of dag) before[l.to].push(l.from);
    const columns = readLayers(steps.map((s) => s.index), before, steps.map(() => 0), 0);
    const stateOfLine = (s) => (s.status === "done" || s.status === "running" ? s.status : "waiting");
    return {
      columns: columns.map((column) => column.map((v) => steps[v].id)),
      links: needed.map((l) => ({ from: steps[l.from].id, to: steps[l.to].id, state: stateOfLine(steps[l.from]) })),
    };
  }

  /// Places `passes`, the lines that go past a column of `chips` (top to bottom): each in the
  /// space over, between or under the chips that takes it least out of its way from `from` to
  /// `to`, as straight on as it can, under them rather than over them when it is the same.
  function placePasses(passes, chips) {
    const spaces = [{ lo: -Infinity, hi: chips[0].top - LINES.edge }];
    let bottom = chips[0].bottom;
    for (const chip of chips.slice(1)) {
      const room = chip.top - bottom;
      if (room > 1) {
        const lo = bottom + Math.min(LINES.clear, room / 2);
        spaces.push({ lo, hi: Math.max(lo, chip.top - Math.min(LINES.clear, room / 2)) });
      }
      bottom = Math.max(bottom, chip.bottom);
    }
    spaces.push({ lo: bottom + LINES.edge, hi: Infinity });
    for (const s of spaces) Object.assign(s, { most: Math.floor((s.hi - s.lo) / LINES.pass) + 1, passes: [] });
    passes.sort((a, b) => a.from - b.from || a.to - b.to);
    for (const p of passes) {
      let best = null;
      let least = Infinity;
      for (const s of spaces) {
        if (s.passes.length >= s.most) continue;
        const y = clamped(p.from, s.lo, s.hi);
        const way = Math.abs(y - p.from) + Math.abs(y - p.to);
        if (way <= least) [best, least] = [s, way];
      }
      best.passes.push(p);
    }
    for (const s of spaces) {
      let least = s.lo;
      for (const p of s.passes) {
        p.in = Math.max(clamped(p.from, s.lo, s.hi), least);
        least = p.in + LINES.pass;
      }
      let most = s.hi;
      for (const p of [...s.passes].reverse()) {
        p.in = Math.min(p.in, most);
        p.out = p.in;
        most = p.in - LINES.pass;
      }
    }
  }

  /// The order, left to right, in which `nets` (see placeNets) turn in their gap: one that
  /// leaves a chip level with a chip another net enters turns before that one does. Where two
  /// nets each have to turn first, one of the chips is entered off its middle: null then, as
  /// the nets have to be read again.
  function turnOrder(nets) {
    const rules = [];
    for (const first of nets) {
      for (const then of nets) {
        if (first === then) continue;
        for (const to of then.to) {
          if (first.from.some((n) => Math.abs(n.out - to.in) < LINES.close)) rules.push({ first, then, to });
        }
      }
    }
    const order = [];
    let rest = nets;
    while (rest.length) {
      const held = rules.filter((r) => rest.includes(r.first) && rest.includes(r.then));
      let net = rest.find((n) => !held.some((r) => r.then === n));
      if (!net) {
        const free = held.filter((r) => r.to.chip && !r.to.moved);
        const rule = free.find((r) => !r.first.to.includes(r.to)) ?? free[0];
        if (rule) {
          const { to, then } = rule;
          const by = Math.min(LINES.port, to.tall / 4);
          to.in += mean(then.from.map((n) => n.out)) < to.in ? -by : by;
          to.moved = true;
          return null;
        }
        [net] = rest;
      }
      order.push(net);
      rest = rest.filter((n) => n !== net);
    }
    return order;
  }

  /// Gives each of `nets` (lines that share their way through the gap between two columns, from
  /// `left` to `right`) the `x` it goes up and down at, null for one that goes straight on. Nets
  /// that would run into each other get lanes of their own.
  function placeNets(nets, left, right) {
    let order = null;
    // Each chip is moved once at most, so this ends.
    while (!order) {
      for (const net of nets) {
        const ys = [...net.from.map((n) => n.out), ...net.to.map((n) => n.in)];
        Object.assign(net, { lo: Math.min(...ys), hi: Math.max(...ys), lane: 0, x: null });
      }
      order = turnOrder(nets.filter((net) => net.lo !== net.hi));
    }
    let lanes = 1;
    order.forEach((net, i) => {
      for (const other of order.slice(0, i)) {
        if (net.lo <= other.hi + LINES.close && other.lo <= net.hi + LINES.close) net.lane = Math.max(net.lane, other.lane + 1);
      }
      lanes = Math.max(lanes, net.lane + 1);
    });
    const apart = Math.min(LINES.lane, (right - left) / (lanes + 1));
    for (const net of order) net.x = (left + right) / 2 + (net.lane - (lanes - 1) / 2) * apart;
  }

  const isBox = (b) => [b?.left, b?.top, b?.width, b?.height].every(Number.isFinite) && b.width > 0 && b.height > 0;

  /// The chips of card `graph` that `boxes` has a size for, by step name, and the columns they
  /// make: each its chips top to bottom, where it starts and ends, and the lines that pass it. A
  /// chip's sides are its whole box's; lines leave it at `end` and enter it at `start`, where it
  /// is `tall` high.
  function readChips(graph, boxes) {
    const chips = new Map();
    const columns = [];
    for (const names of graph.columns) {
      const own = [];
      for (const id of names) {
        const box = choiceOf(boxes, id);
        if (!isBox(box)) continue;
        const { left, top, width, height } = box;
        const joins = isBox(box.chip) ? box.chip : box;
        const middle = joins.top + joins.height / 2;
        const chip = {
          chip: true, col: columns.length, left, right: left + width, top, bottom: top + height, in: middle, out: middle,
          start: joins.left, end: joins.left + joins.width, tall: joins.height,
        };
        chips.set(id, chip);
        own.push(chip);
      }
      if (!own.length) continue;
      own.sort((a, b) => a.top - b.top);
      columns.push({
        chips: own, passes: [], left: Math.min(...own.map((c) => c.left)), right: Math.max(...own.map((c) => c.right)),
      });
    }
    return { chips, columns };
  }

  /// Adds to each of `ways` ([chip, chip], or null) the places where it passes the columns in
  /// between. Lines share their way there: those to one step, else those from one step.
  function passColumns(ways, columns) {
    const long = ways.filter((way) => way && way[1].col - way[0].col > 1);
    const ends = new Map();
    for (const [, b] of long) ends.set(b, (ends.get(b) ?? 0) + 1);
    const passes = new Map();
    for (const way of long) {
      const [a, b] = way;
      const owner = ends.get(b) > 1 ? b : a;
      const own = passes.get(owner) ?? passes.set(owner, new Map()).get(owner);
      const between = [];
      for (let col = a.col + 1; col < b.col; col += 1) {
        if (!own.has(col)) {
          const pass = { col, own, before: new Set(), ends: new Set(), in: 0, out: 0 };
          own.set(col, pass);
          columns[col].passes.push(pass);
        }
        const pass = own.get(col);
        pass.before.add(between.at(-1) ?? a);
        pass.ends.add(b);
        between.push(pass);
      }
      way.splice(1, 0, ...between);
    }
    for (const { passes: own, chips } of columns) {
      for (const p of own) {
        // One that comes past the column before too goes straight on, or two could change places.
        p.from = p.own.get(p.col - 1)?.out ?? mean([...p.before].map((n) => n.out));
        p.to = mean([...p.ends].map((n) => n.in));
      }
      if (own.length) placePasses(own, chips);
    }
  }

  /// The lines between the chips of card `graph` (cardGraph's). `boxes` (a Map or an object, by
  /// step name) has each chip's { left, top, width, height } in CSS pixels, all from one corner,
  /// with the box its lines join as `chip` where that is only a part of it.
  /// A line leaves a chip's right side, turns in the gaps between columns and enters the next
  /// chip's left side; past a column it goes between its chips, or over or under them. Lines
  /// from one step or to one step share their way. What it gives is in docs/plan-layout.md.
  function cardLines(graph, boxes) {
    const { chips, columns } = readChips(graph, boxes);
    const ways = graph.links.map((l) => {
      const [a, b] = [chips.get(l.from), chips.get(l.to)];
      if (!a || !b) return null;
      for (let col = a.col; col < b.col; col += 1) if (columns[col + 1].left <= columns[col].right) return null;
      return [a, b];
    });
    passColumns(ways, columns);

    // In each gap, what leaves for the same places is one net, with one way up and down.
    const next = columns.map(() => new Map());
    for (const way of ways.filter(Boolean)) {
      for (let i = 0; i + 1 < way.length; i += 1) {
        const from = next[way[i].col];
        (from.get(way[i]) ?? from.set(way[i], new Set()).get(way[i])).add(way[i + 1]);
      }
    }
    const netOf = new Map();
    const corner = new Map();
    next.forEach((from, col) => {
      const nets = [];
      for (const [node, to] of from) {
        let net = nets.find((n) => n.to.length === to.size && n.to.every((t) => to.has(t)));
        if (!net) {
          net = { from: [], to: [...to] };
          nets.push(net);
        }
        net.from.push(node);
        netOf.set(node, net);
      }
      if (!nets.length) return;
      const [left, right] = [columns[col].right, columns[col + 1].left];
      placeNets(nets, left, right);
      // A corner stays in its gap, so that it cuts no chip's corner.
      for (const { x } of nets) if (x !== null) corner.set(x, Math.min(LINES.radius, x - left, right - x));
    });

    const connections = graph.links.map((l, k) => {
      const way = ways[k];
      if (!way) return { ...l, points: null };
      const points = [[way[0].end, way[0].out]];
      for (let i = 0; i + 1 < way.length; i += 1) {
        const { x } = netOf.get(way[i]);
        if (x !== null) points.push([x, way[i].out], [x, way[i + 1].in]);
      }
      points.push([way.at(-1).start, way.at(-1).in]);
      return { ...l, points: rounded(simplify(points), corner) };
    });
    const ys = [
      ...[...chips.values()].flatMap((c) => [c.top, c.bottom]),
      ...connections.flatMap((c) => (c.points ?? []).map((p) => p.y)),
    ];
    return {
      connections,
      paths: pathsOf(connections),
      top: ys.length ? Math.min(...ys) : 0,
      bottom: ys.length ? Math.max(...ys) : 0,
    };
  }

  /// `points` with the radius `r` of the corner at each (0 at the ends): what `corner` has for
  /// its x at most, and no more than its two sides have room for.
  function rounded(points, corner) {
    const last = points.length - 1;
    // A side with a corner at both its ends has half of it for each.
    const side = (i) => (Math.abs(points[i].x - points[i - 1].x) + Math.abs(points[i].y - points[i - 1].y))
      / (i > 1 && i < last ? 2 : 1);
    return points.map((p, i) => ({ ...p, r: i > 0 && i < last ? Math.min(corner.get(p.x), side(i), side(i + 1)) : 0 }));
  }

  /// One SVG path's data for each state of `connections`, "" for a state none has. What lines of
  /// a state share is in it once, so that a dashed line stays dashed there.
  function pathsOf(connections) {
    const paths = {};
    for (const state of ["waiting", "done", "running"]) {
      paths[state] = pathOnce(connections.filter((c) => c.state === state && c.points).map((c) => c.points));
    }
    return paths;
  }

  /// The data of one SVG path through each of `lines` ([{ x, y, r }]), each stretch in it once,
  /// but for what they share with the lines `over` it, drawn on their own.
  function pathOnce(lines, over = []) {
    const covered = new Map();
    const curves = new Set();
    let d = "";
    let pen = "";
    let drawn = false;
    const draw = (from, by, to) => {
      if (!drawn) return;
      const [start, end] = [`${from.x} ${from.y}`, `${to.x} ${to.y}`];
      if (pen !== start) d += `M${start}`;
      d += `${by}${end}`;
      pen = end;
    };
    /// The straight line from `a` to `b`, but for what is drawn of it already.
    const straight = (a, b) => {
      const along = a.y === b.y ? "x" : "y";
      const key = along === "x" ? `y${a.y}` : `x${a.x}`;
      const before = covered.get(key) ?? covered.set(key, []).get(key);
      const [lo, hi] = [Math.min(a[along], b[along]), Math.max(a[along], b[along])];
      if (lo === hi) return;
      let parts = [[lo, hi]];
      for (const [from, to] of before) {
        parts = parts.flatMap(([p, q]) => (to <= p || from >= q ? [[p, q]] : [[p, from], [to, q]].filter(([m, n]) => m < n)));
      }
      before.push([lo, hi]);
      if (a[along] > b[along]) parts = parts.reverse().map(([p, q]) => [q, p]);
      for (const [p, q] of parts) draw({ ...a, [along]: p }, "L", { ...a, [along]: q });
    };
    const toward = (p, q) => ({
      x: hundredth(p.x + Math.sign(q.x - p.x) * p.r), y: hundredth(p.y + Math.sign(q.y - p.y) * p.r),
    });
    for (const [k, points] of [...over, ...lines].entries()) {
      drawn = k >= over.length;
      let at = toward(points[0], points[0]);
      for (let i = 1; i < points.length; i += 1) {
        const p = points[i];
        const from = toward(p, points[i - 1]);
        straight(at, from);
        if (i === points.length - 1) break;
        at = toward(p, points[i + 1]);
        const by = `Q${hundredth(p.x)} ${hundredth(p.y)} `;
        const key = `${from.x} ${from.y} ${by}${at.x} ${at.y}`;
        if (!curves.has(key)) draw(from, by, at);
        curves.add(key);
      }
    }
    return d;
  }

  /// Step `id`'s own lines of `lines` (cardLines'), into it and out of it, with paths of their
  /// own, to draw over the rest while the step is pointed at or focused.
  function cardLinesOf(lines, id) {
    const connections = lines.connections.filter((c) => c.from === id || c.to === id);
    return { connections, paths: pathsOf(connections) };
  }

  /// One SVG path's data for the lines of `lines` (cardLines') that aren't step `id`'s own, to
  /// draw dimmed under those: without what they share, or it would show through a dotted line.
  function cardOthers(lines, id) {
    const placed = lines.connections.filter((c) => c.points);
    const own = placed.filter((c) => c.from === id || c.to === id);
    return pathOnce(placed.filter((c) => !own.includes(c)).map((c) => c.points), own.map((c) => c.points));
  }

  return { SIZE, FONTS, KINDS, STATUSES, REST, layout, wrap, cardGraph, cardLines, cardLinesOf, cardOthers };
})();
