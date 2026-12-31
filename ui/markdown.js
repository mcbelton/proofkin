// Minimal, safe Markdown (task results, task and step text, chat messages): builds DOM nodes
// with textContent only, so markup in the text stays text. Loaded before app.js; it needs
// nothing from it.
//
// What a text links is up to who shows it (`refs`, all optional): `mentions` (a Map of the
// names of the peers it knows to the hue of their avatar) makes @name a chip in that hue,
// `issues` (a GitHub repository, owner/repo) makes #N a link to that issue on `host` (that
// repository's, github.com when left out, #4430), or to that pull request for a number in
// `pulls` (a Set of the numbers known to be its pull requests, #2332),
// and `breaks` keeps a paragraph's line breaks (a chat message's bubble shows them); `shown`
// (a Map of peers' real names to the names their owner shows them by, #1890) shows a mentioned
// peer by that name, its real one in its tooltip. Without them, @name
// and #N are text. The Documents view (ui/docs-reader.js) passes three more: `fence(lang,
// code)` draws a fenced block with a language (a Mermaid diagram) as the node it returns, or
// as code when it returns null; `outline`, an array, gets each heading as { level, text,
// node }, with the heading at the level it was written (# to ######); and `link(target,
// label)` makes a link to anything but a web address (another document) the node it returns,
// or leaves it as written when it returns null.
//
// Text from outside (a request in the Inbox, a peer's output, #2624) is drawn inert. Raw HTML
// is always text: an <img onerror>, a <script> or an HTML comment shows as written and never
// runs. A Markdown image ![alt](src) shows only from this page's own server (a path that starts
// with one /) or a data:image address; any other image is never loaded, and shows as "image
// blocked: <host>". With `untrusted: true` in refs, every web link, a #N one too, also shows its
// destination host after its text (so "[https://good.example](https://evil.example)" can't hide
// where it goes), and every zero-width, other invisible and bidi (text direction) control character shows
// as a ⟨U+XXXX⟩ marker, with the count of them in the whole text in a note above it.
"use strict";

// GitHub's owner/repo, as a tracker's repository is named: nothing else becomes a link.
const MD_REPO = /^[A-Za-z0-9-]+\/[A-Za-z0-9._-]+$/;
// The host that repository is on.
const MD_REPO_HOST = /^[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?$/;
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

// Characters that don't show, or that reorder the text around them: bidi (text direction)
// controls, then zero-width and other invisible characters, Unicode tags (which can spell out
// hidden ASCII) and variation selectors, which can hide bytes after any character. A zero-width
// joiner counts unless it joins two emoji (as in 👩‍💻), and the emoji and text presentation
// selectors (U+FE0F, U+FE0E) unless they follow a character that has an emoji form (as in ❤️).
const MD_BIDI = /[\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/u;
const MD_HIDDEN = /[\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069\u00AD\u034F\u115F\u1160\u17B4\u17B5\u180E\u200B\u200C\u2060-\u2064\u206A-\u206F\u3164\uFE00-\uFE0D\uFEFF\uFFA0\uFFF9-\uFFFB\u{E0000}-\u{E007F}\u{E0100}-\u{E01EF}]|(?<!\p{Emoji})[\uFE0E\uFE0F]|(?<![\p{Extended_Pictographic}\p{Emoji_Modifier}]\uFE0F?)\u200D|\u200D(?!\p{Extended_Pictographic})/gu;

/// How many hidden characters `text` holds (MD_HIDDEN).
function mdHiddenCount(text) {
  return (String(text).match(MD_HIDDEN) || []).length;
}

/// The marker a hidden character shows as: ⟨U+200B⟩.
function mdHiddenMarker(ch) {
  return `⟨U+${ch.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}⟩`;
}

/// `text` as it shows: with refs.untrusted, each hidden character as a marker that names it
/// (the nodes), otherwise the text as is.
function mdShow(text, refs) {
  if (!refs.untrusted || !mdHiddenCount(text)) return [text];
  const nodes = [];
  let last = 0;
  for (const m of String(text).matchAll(MD_HIDDEN)) {
    if (m.index > last) nodes.push(text.slice(last, m.index));
    const kind = MD_BIDI.test(m[0]) ? "text direction control" : "invisible character";
    const marker = mdHiddenMarker(m[0]);
    nodes.push(mdEl("span", { class: "md-hidden", title: `Hidden ${kind} ${marker.slice(1, -1)}`, text: marker }));
    last = m.index + m[0].length;
  }
  if (last < text.length) nodes.push(text.slice(last));
  return nodes;
}

/// The words `text` shows as (mdShow), for an accessible name that matches them.
function mdShownText(text, refs) {
  return refs.untrusted ? String(text).replace(MD_HIDDEN, mdHiddenMarker) : text;
}

/// The host a web address `url` goes to, as the browser reads it: after any user:password@
/// part, with \ read as /. Empty when it names none.
function mdHost(url) {
  if (/^https?:/i.test(url) && typeof URL === "function") {
    try {
      return new URL(url).hostname;
    } catch {
      // Not an address the browser takes: read its host from the text below.
    }
  }
  const m = /^(?:[a-z][a-z0-9+.-]*:)?[/\\]+(?:[^/\\?#]*@)?(\[[^\]/\\?#]*\]|[^/\\?#:@]*)/i.exec(url);
  return m ? m[1].toLowerCase() : "";
}

/// `text` with the @names of the peers in refs.mentions as chips (the name kept as text, so
/// the color never says it alone) and #N as links to issue N of refs.issues on refs.host, named
/// and linked as pull request N when refs.pulls has N (GitHub numbers both in one sequence); the
/// rest, and any @name or #N it doesn't know, stays text.
function mdRefs(text, refs) {
  const mentions = refs.mentions instanceof Map && refs.mentions.size ? refs.mentions : null;
  const site = refs.host || "github.com";
  const repo = typeof refs.issues === "string" && MD_REPO.test(refs.issues) && MD_REPO_HOST.test(site) ? refs.issues : null;
  if (!mentions && !repo) return mdShow(text, refs);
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
      const href = `https://${site}/${repo}/${pull ? "pull" : "issues"}/${issue}`;
      const kind = pull ? "Pull request" : "Issue";
      const attrs = { class: "md-issue", href, target: "_blank", rel: "noopener" };
      if (refs.untrusted) {
        // As any link in text from outside, its host shows after its text (mdLink).
        const host = mdHost(href);
        node = mdEl("a", { ...attrs, "aria-label": `${kind} #${issue} (${host}) of ${repo} (opens a new tab)` },
          `#${issue}`, mdEl("span", { class: "md-host", text: ` (${host})` }));
      } else {
        node = mdEl("a", { ...attrs, "aria-label": `${kind} #${issue} of ${repo} on GitHub (opens a new tab)`, text: `#${issue}` });
      }
    }
    if (!node) continue;
    if (m.index > last) nodes.push(...mdShow(text.slice(last, m.index), refs));
    nodes.push(node);
    last = m.index + length;
  }
  if (last < text.length) nodes.push(...mdShow(text.slice(last), refs));
  return nodes;
}

// Inline Markdown: `code`, ![alt](src) (mdImage), [text](https://…) and <https://…> (a web
// address only: any other target, such as a path, becomes a link only through
// `refs.link(target, label)`, which returns its node or null), **bold** and *italic* (its stars
// next to its words, so 2 * 3 * 4 stays text), whose text may hold code and links.
const MD_INLINE = /`[^`]+`|!\[(?<alt>[^\]\n]*)\]\((?<src>[^\s()<>"]+)\)|\[(?<label>[^\]\n]+)\]\((?<url>[^\s()<>"]+)\)|<(?<auto>https?:\/\/[^\s<>"]+)>|\*\*[^*]+\*\*|(?<![\w*])\*(?![\s*])(?:[^*]*?[^\s*])?\*(?![\w*])/g;

/// A link to the web address `url`. With refs.untrusted its host shows after its text, in the
/// link and its accessible name.
function mdLink(label, url, refs) {
  const attrs = { class: "md-link", href: url, target: "_blank", rel: "noopener noreferrer" };
  if (!refs.untrusted) return mdEl("a", { ...attrs, "aria-label": `${label} (opens a new tab)`, text: label });
  const host = mdHost(url);
  return mdEl("a", { ...attrs, "aria-label": `${mdShownText(label, refs)} (${host}) (opens a new tab)` },
    mdShow(label, refs), mdEl("span", { class: "md-host", text: ` (${host})` }));
}

/// A Markdown image: drawn only from this page's server (a path that starts with one /, as the
/// Content-Security-Policy's img-src 'self' allows) or a data:image address, which fetch nothing
/// from anywhere else. Any other image is never loaded: it shows as "image blocked: <host>".
function mdImage(alt, src, refs) {
  if (/^data:image\/[\w.+-]+[;,]/i.test(src) || /^\/(?![/\\])[^\\\x00-\x20\x7f]*$/.test(src)) {
    return mdEl("img", { class: "md-image", src, alt: mdShownText(alt, refs) });
  }
  const host = mdHost(src) || "not a web address";
  return mdEl("span", { class: "md-image-blocked" }, mdShow(`image blocked: ${host}`, refs));
}

function inlineMd(text, refs = {}) {
  const nodes = [];
  const re = new RegExp(MD_INLINE);
  // Text from outside links only to an address whose host shows, with nothing hidden in it.
  const linkable = (url) => !refs.untrusted || (!mdHiddenCount(url) && mdHost(url) !== "");
  let last = 0;
  let m;
  while ((m = re.exec(text))) {
    const t = m[0];
    const { alt, src, label, url, auto } = m.groups;
    let node;
    // Code stays as written: an @name or #N in it is code.
    if (t.startsWith("`")) node = mdEl("code", {}, mdShow(t.slice(1, -1), refs));
    else if (src !== undefined) node = mdImage(alt, src, refs);
    else if (auto && linkable(auto)) node = mdLink(auto, auto, refs);
    else if (url && /^https?:\/\/./.test(url) && linkable(url)) node = mdLink(label, url, refs);
    else if (url || auto) {
      node = url && typeof refs.link === "function" ? refs.link(url, inlineMd(label, refs)) : null;
      // No one takes it: its text stays as written, read on from just after its "[" or "<".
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
  if (head === undefined) return mdEl("p", {}, mdShow(rows.join("\n"), refs));
  return mdEl("div", { class: "table-wrap" }, mdEl("table", {},
    mdEl("thead", {}, mdEl("tr", {}, ...cells(head).map((c) => mdEl("th", { scope: "col" }, inlineMd(c, refs))))),
    mdEl("tbody", {}, ...body.map((r) => mdEl("tr", {}, ...cells(r).map((c) => mdEl("td", {}, inlineMd(c, refs))))))));
}

/// The note that text from outside starts with when it holds hidden characters: how many
/// `text` holds, all of it counted; null when it holds none.
function mdHiddenNote(text) {
  const hidden = mdHiddenCount(text);
  if (!hidden) return null;
  return mdEl("p", {
    class: "md-hidden-count", role: "note",
    text: `${hidden} hidden character${hidden === 1 ? "" : "s"} (invisible or text direction controls) in this text, shown as ⟨U+…⟩ markers.`,
  });
}

function renderMarkdown(text, refs = {}) {
  const root = mdEl("div", { class: "md" });
  // Text from outside says first how many hidden characters it holds.
  const note = refs.untrusted ? mdHiddenNote(text) : null;
  if (note) root.append(note);
  return mdBlocks(text, refs, root);
}

// Quote in question puts numbered web addresses at the end of each quote. Resolve only a
// complete set within that block, then use the usual inline link rendering and host checks.
function mdQuotedLinks(lines) {
  const split = lines.lastIndexOf(">");
  if (split < 1 || split === lines.length - 1) return null;
  const links = new Map();
  for (const line of lines.slice(split + 1)) {
    const ref = /^> \[(\d+)\]: (https?:\/\/[^\s()<>"]+)$/.exec(line);
    if (!ref || links.has(ref[1])) return null;
    links.set(ref[1], ref[2]);
  }
  const body = lines.slice(0, split).join("\n").replace(/\[([^\]\n]+)\]\[(\d+)\]/g, (match, label, n) => {
    const url = links.get(n);
    if (!url) return match;
    links.delete(n);
    return `[${label}](${url})`;
  });
  return links.size ? null : body;
}

/// The blocks of Markdown `text`, appended to `root`.
function mdBlocks(text, refs, root) {
  const join = refs.breaks ? "\n" : " ";
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  let list = null;
  let listType = null;
  let para = [];
  const flushPara = () => {
    if (para.length) {
      const quoted = refs.breaks && para.every((line) => line.startsWith(">")) ? mdQuotedLinks(para) : null;
      root.append(mdEl("p", {}, inlineMd(quoted ?? para.join(join), refs)));
    }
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
      root.append(mdEl("details", {}, mdEl("summary", {}, mdShow(details[1], refs)),
        mdBlocks(inner.join("\n"), refs, mdEl("div", { class: "md" }))));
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
      root.append(drawn ?? mdEl("pre", {}, mdEl("code", {}, mdShow(code.join("\n"), refs))));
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
