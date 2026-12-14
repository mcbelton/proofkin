// Minimal, safe Markdown (task results, task and step text, chat messages): builds DOM nodes
// with textContent only, so markup in the text stays text. Loaded before app.js; it needs
// nothing from it.
//
// What a text links is up to who shows it (`refs`, all optional): `mentions` (a Map of the
// names of the peers it knows to the hue of their avatar) makes @name a chip in that hue,
// `issues` (a GitHub repository, owner/repo) makes #N a link to that issue, or to that pull
// request for a number in `pulls` (a Set of the numbers known to be its pull requests, #2332),
// and `breaks` keeps a paragraph's line breaks (a chat message's bubble shows them); `shown`
// (a Map of peers' real names to the names their owner shows them by, #1890) shows a mentioned
// peer by that name, its real one in its tooltip. Without them, @name
// and #N are text. The Documents view (ui/docs-reader.js) passes three more: `fence(lang,
// code)` draws a fenced block with a language (a Mermaid diagram) as the node it returns, or
// as code when it returns null; `outline`, an array, gets each heading as { level, text,
// node }, with the heading at the level it was written (# to ######); and `link(target,
// label)` makes a link to anything but a web address (another document) the node it returns,
// or leaves it as written when it returns null.
"use strict";

// GitHub's owner/repo, as a tracker's repository is named: nothing else becomes a link.
const MD_REPO = /^[A-Za-z0-9-]+\/[A-Za-z0-9._-]+$/;
// @name where a name starts (not in an e-mail address), as peers' names are written; #N not
// in owner/repo#N, an HTML entity or a word.
const MD_REFS = /(?<![\w@.#&/-])@(?<name>[A-Za-z0-9_-][A-Za-z0-9._-]{0,63})|(?<![\w@.#&/-])#(?<issue>[1-9]\d{0,8})(?![\w-])/g;

function mdEl(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else node.setAttribute(key, value);
  }
  for (const child of children.flat()) node.append(child);
  return node;
}

/// `text` with the @names of the peers in refs.mentions as chips (the name kept as text, so
/// the color never says it alone) and #N as links to issue N of refs.issues, named and linked
/// as pull request N when refs.pulls has N (GitHub numbers both in one sequence); the rest, and
/// any @name or #N it doesn't know, stays text.
function mdRefs(text, refs) {
  const mentions = refs.mentions instanceof Map && refs.mentions.size ? refs.mentions : null;
  const repo = typeof refs.issues === "string" && MD_REPO.test(refs.issues) ? refs.issues : null;
  if (!mentions && !repo) return [text];
  const nodes = [];
  let last = 0;
  for (const m of text.matchAll(MD_REFS)) {
    const { name: written, issue } = m.groups;
    let node = null;
    let length = m[0].length;
    if (written && mentions) {
      // A name may end a sentence: "@alice." mentions alice.
      let name = written;
      while (!mentions.has(name) && /.[._-]$/.test(name)) name = name.slice(0, -1);
      if (mentions.has(name)) {
        // A peer its owner shows by another name (refs.shown, #1890) shows by it, its real name
        // in its tooltip and accessible description.
        const shown = refs.shown instanceof Map ? refs.shown.get(name) : null;
        const real = shown ? { title: `Real name: ${name}`, "aria-description": `Real name: ${name}` } : {};
        node = mdEl("span", { class: "mention", "data-hue": String(mentions.get(name)), ...real, text: `@${shown || name}` });
        length = name.length + 1;
      }
    } else if (issue && repo) {
      const pull = refs.pulls instanceof Set && refs.pulls.has(Number(issue));
      node = mdEl("a", {
        class: "md-issue", href: `https://github.com/${repo}/${pull ? "pull" : "issues"}/${issue}`, target: "_blank", rel: "noopener",
        "aria-label": `${pull ? "Pull request" : "Issue"} #${issue} of ${repo} on GitHub (opens a new tab)`, text: `#${issue}`,
      });
    }
    if (!node) continue;
    if (m.index > last) nodes.push(text.slice(last, m.index));
    nodes.push(node);
    last = m.index + length;
  }
  if (last < text.length) nodes.push(text.slice(last));
  return nodes;
}

// Inline Markdown: `code`, [text](https://…) and <https://…> (a web address only: any other
// target, such as a path, becomes a link only through `refs.link(target, label)`, which returns
// its node or null), **bold** and *italic* (its stars next to its words, so 2 * 3 * 4 stays
// text), whose text may hold code and links.
const MD_INLINE = /`[^`]+`|\[(?<label>[^\]\n]+)\]\((?<url>[^\s()<>"]+)\)|<(?<auto>https?:\/\/[^\s<>"]+)>|\*\*[^*]+\*\*|(?<![\w*])\*(?![\s*])(?:[^*]*?[^\s*])?\*(?![\w*])/g;

function mdLink(label, url) {
  return mdEl("a", {
    class: "md-link", href: url, target: "_blank", rel: "noopener noreferrer",
    "aria-label": `${label} (opens a new tab)`, text: label,
  });
}

function inlineMd(text, refs = {}) {
  const nodes = [];
  const re = new RegExp(MD_INLINE);
  let last = 0;
  let m;
  while ((m = re.exec(text))) {
    const t = m[0];
    const { label, url, auto } = m.groups;
    let node;
    // Code stays as written: an @name or #N in it is code.
    if (t.startsWith("`")) node = mdEl("code", { text: t.slice(1, -1) });
    else if (auto) node = mdLink(auto, auto);
    else if (url && /^https?:\/\/./.test(url)) node = mdLink(label, url);
    else if (url) {
      node = typeof refs.link === "function" ? refs.link(url, inlineMd(label, refs)) : null;
      // No one takes it: its text stays as written, read on from just after its "[".
      if (!node) {
        re.lastIndex = m.index + 1;
        continue;
      }
    } else if (t.startsWith("**")) node = mdEl("strong", {}, inlineMd(t.slice(2, -2), refs));
    else node = mdEl("em", {}, inlineMd(t.slice(1, -1), refs));
    if (m.index > last) nodes.push(...mdRefs(text.slice(last, m.index), refs));
    nodes.push(node);
    last = m.index + t.length;
  }
  if (last < text.length) nodes.push(...mdRefs(text.slice(last), refs));
  return nodes;
}

function mdTable(rows, refs = {}) {
  const cells = (row) => row.trim().replace(/^\||\|$/g, "").split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, "|"));
  const [head, ...body] = rows.filter((r) => !/^\s*\|?\s*:?-{3,}/.test(r));
  // Not a real table (e.g. only a separator line): show the text as is.
  if (head === undefined) return mdEl("p", { text: rows.join("\n") });
  return mdEl("div", { class: "table-wrap" }, mdEl("table", {},
    mdEl("thead", {}, mdEl("tr", {}, ...cells(head).map((c) => mdEl("th", { scope: "col" }, inlineMd(c, refs))))),
    mdEl("tbody", {}, ...body.map((r) => mdEl("tr", {}, ...cells(r).map((c) => mdEl("td", {}, inlineMd(c, refs))))))));
}

function renderMarkdown(text, refs = {}) {
  const join = refs.breaks ? "\n" : " ";
  const root = mdEl("div", { class: "md" });
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  let list = null;
  let listType = null;
  let para = [];
  const flushPara = () => {
    if (para.length) root.append(mdEl("p", {}, inlineMd(para.join(join), refs)));
    para = [];
  };
  const endList = () => { list = null; listType = null; };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    // Collapsible sections in evidence reports: rendered as <details>, content as Markdown.
    const details = line.match(/^<details><summary>(.*)<\/summary>$/);
    if (details) {
      flushPara(); endList();
      const inner = [];
      for (i++; i < lines.length && lines[i].trim() !== "</details>"; i++) inner.push(lines[i]);
      root.append(mdEl("details", {}, mdEl("summary", { text: details[1] }), renderMarkdown(inner.join("\n"), refs)));
      continue;
    }
    if (/^\s*\|/.test(line)) {
      flushPara(); endList();
      const rows = [];
      for (; i < lines.length && /^\s*\|/.test(lines[i]); i++) rows.push(lines[i]);
      i--;
      root.append(mdTable(rows, refs));
      continue;
    }
    const fence = line.match(/^\s*(`{3,})/);
    if (fence) {
      flushPara(); endList();
      // Only a line of as many backticks or more closes it, so a longer fence holds
      // shorter ones as text (e.g. a plan whose steps have code blocks of their own).
      const closes = (l) => /^`+$/.test(l.trim()) && l.trim().length >= fence[1].length;
      const code = [];
      for (i++; i < lines.length && !closes(lines[i]); i++) code.push(lines[i]);
      const lang = line.trim().slice(fence[1].length).trim().split(/\s+/)[0];
      const drawn = lang && typeof refs.fence === "function" ? refs.fence(lang, code.join("\n")) : null;
      root.append(drawn ?? mdEl("pre", {}, mdEl("code", { text: code.join("\n") })));
      continue;
    }
    // A rule (---, *** or ___) on its own line; right under a text line it stays text.
    if (!para.length && /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/.test(line)) {
      endList();
      root.append(mdEl("hr"));
      continue;
    }
    const outline = Array.isArray(refs.outline) ? refs.outline : null;
    const heading = line.match(outline ? /^(#{1,6})\s+(.*)$/ : /^(#{1,4})\s+(.*)$/);
    if (heading) {
      flushPara(); endList();
      const level = outline ? heading[1].length : Math.min(6, heading[1].length + 2);
      const written = outline ? heading[2].replace(/\s+#+\s*$/, "") : heading[2];
      const node = mdEl(`h${level}`, {}, inlineMd(written, refs));
      root.append(node);
      if (outline) outline.push({ level, text: node.textContent, node });
      continue;
    }
    const item = line.match(/^\s*([-*+]|\d+[.)])\s+(.*)$/);
    if (item) {
      flushPara();
      const type = /\d/.test(item[1]) ? "ol" : "ul";
      if (!list || listType !== type) {
        list = mdEl(type);
        listType = type;
        root.append(list);
      }
      list.append(mdEl("li", {}, inlineMd(item[2], refs)));
      continue;
    }
    if (!line.trim()) { flushPara(); endList(); continue; }
    if (list && /^\s{2,}/.test(line)) { list.lastChild.append(join, ...inlineMd(line.trim(), refs)); continue; }
    endList();
    para.push(line.trim());
  }
  flushPara();
  return root;
}
