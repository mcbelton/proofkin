// The Documents view's reader. It runs only in the documents sandbox: /preview/{cap}/, served
// with crate::docs::DOCS_CSP, an opaque origin with no network. The page that opens it supplies
// a private port for reading listed documents. Older views have their text in #docs-data.
// The reader draws the documents with ui/markdown.js and their Mermaid diagrams with
// the vendored Mermaid (vendor/mermaid, run with securityLevel "strict"), whose SVG it cleans
// again before showing it. It draws one document at a time: the first at once, each other one
// when it is opened. A relative link between documents opens the other one in the reader, at
// the heading or anchor it names.
"use strict";

const docsReader = (() => {
  const NO_MERMAID = "Diagrams can't be drawn: this build has no Mermaid (see vendor/mermaid/VENDORED.md). Its Mermaid source is below.";

  function h(tag, attrs = {}, ...children) {
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(attrs)) {
      if (value === null || value === undefined || value === false) continue;
      if (key === "class") node.className = value;
      else if (key === "text") node.textContent = value;
      else if (key.startsWith("on") && typeof value === "function") node.addEventListener(key.slice(2), value);
      else node.setAttribute(key, value === true ? "" : value);
    }
    for (const child of children.flat()) {
      if (child !== null && child !== undefined && child !== false) node.append(child);
    }
    return node;
  }

  const message = (err) => String(err?.message ?? err ?? "unknown error").trim() || "unknown error";

  // ---------- diagrams ----------

  const KIND_NAMES = {
    flowchart: "flowchart",
    graph: "flowchart",
    sequenceDiagram: "sequence diagram",
    classDiagram: "class diagram",
    erDiagram: "ER diagram",
    stateDiagram: "state diagram",
    "stateDiagram-v2": "state diagram",
    C4Context: "C4 context diagram",
    C4Container: "C4 container diagram",
    C4Component: "C4 component diagram",
    C4Dynamic: "C4 dynamic diagram",
    C4Deployment: "C4 deployment diagram",
  };

  /// What a diagram's source says about it: its type (its first word), its title (front
  /// matter's title:, accTitle: or a title line), its description (accDescr:), and whether it
  /// is a use case diagram (a flowchart whose actors have the class actor).
  function diagramInfo(source) {
    const lines = source.replace(/\r\n/g, "\n").split("\n");
    let i = 0;
    let title = null;
    let description = null;
    while (i < lines.length && !lines[i].trim()) i++;
    if (lines[i]?.trim() === "---") {
      for (i++; i < lines.length && lines[i].trim() !== "---"; i++) {
        const m = lines[i].match(/^\s*title:\s*(.+?)\s*$/);
        if (m) title = m[1].replace(/^(["'])(.*)\1$/, "$2");
      }
      i++;
    }
    let kind = "";
    for (; i < lines.length; i++) {
      const t = lines[i].trim();
      if (!t || t.startsWith("%%")) continue;
      kind = t.split(/\s+/)[0];
      break;
    }
    for (const line of lines) {
      const t = line.trim();
      let m;
      if (!title && (m = t.match(/^accTitle\s*:\s*(.+)$/))) title = m[1];
      else if (!description && (m = t.match(/^accDescr\s*:\s*(.+)$/))) description = m[1];
      else if (!title && (m = t.match(/^title\s+(.+)$/))) title = m[1];
    }
    const useCase = /^(flowchart|graph)$/.test(kind)
      && /:::\s*actor\b|^\s*class\s+\S.*\sactor\s*;?\s*$/m.test(source);
    const name = useCase ? "use case diagram" : KIND_NAMES[kind] ?? (kind ? `${kind} diagram` : "diagram");
    return { kind, name, title, description, useCase };
  }

  // What a diagram's SVG may not hold: anything that runs, loads or submits, and animation
  // that could set a link.
  const BANNED = new Set(["script", "iframe", "frame", "frameset", "object", "embed", "link", "meta",
    "base", "form", "input", "button", "textarea", "select", "audio", "video", "img", "picture",
    "source", "track", "set", "animate",
    "animatemotion", "animatetransform", "handler", "listener"]);
  const URL_ATTRS = new Set(["href", "xlink:href", "src", "action", "formaction", "data", "srcdoc",
    "from", "to", "values", "by"]);

  const attributeNames = (node) => (typeof node.getAttributeNames === "function"
    ? node.getAttributeNames()
    : [...(node.attributes ?? [])].map((a) => a.name));

  function cleanAttributes(node) {
    for (const name of attributeNames(node)) {
      const lower = name.toLowerCase();
      const value = String(node.getAttribute(name) ?? "").trim();
      if (lower.startsWith("on") || (URL_ATTRS.has(lower) && !value.startsWith("#"))) node.removeAttribute(name);
    }
  }

  /// Cleans a diagram's SVG in place: drops the elements in BANNED, event handler attributes
  /// and every link that leaves the SVG (an href other than #id). Returns it.
  function sanitizeSvg(svg) {
    if (!svg || String(svg.localName).toLowerCase() !== "svg") throw new Error("the renderer didn't return an SVG");
    const walk = (node) => {
      cleanAttributes(node);
      for (const child of [...node.children]) {
        if (BANNED.has(String(child.localName).toLowerCase())) child.remove();
        else walk(child);
      }
    };
    walk(svg);
    return svg;
  }

  /// Mermaid writes its SVG as HTML, so a prefix it uses can be undeclared: C4's person icon
  /// has an xlink:href, which XML refuses unless the svg element declares xlink.
  function parseSvg(text) {
    const svg = String(text);
    const declared = /^\s*<svg\b[^>]*\sxmlns:xlink\s*=/.test(svg);
    const source = declared ? svg : svg.replace(/^\s*<svg\b/, '<svg xmlns:xlink="http://www.w3.org/1999/xlink"');
    const parsed = new DOMParser().parseFromString(source, "image/svg+xml");
    const root = parsed.documentElement;
    if (!root || root.localName !== "svg" || parsed.getElementsByTagName("parsererror").length) {
      throw new Error("the diagram's SVG doesn't parse");
    }
    return document.importNode(root, true);
  }

  /// The renderer over Mermaid (window.mermaid), or null when this build has none:
  /// render(source, theme) resolves to the diagram's SVG element, or rejects with Mermaid's
  /// error.
  function mermaidRenderer(mermaid) {
    if (!mermaid || typeof mermaid.render !== "function" || typeof mermaid.initialize !== "function") return null;
    let seq = 0;
    return {
      config(theme) {
        return {
          startOnLoad: false,
          securityLevel: "strict",
          htmlLabels: false,
          flowchart: { htmlLabels: false },
          theme: theme === "dark" ? "dark" : "default",
        };
      },
      async render(source, theme) {
        mermaid.initialize(this.config(theme));
        const id = `docs-mermaid-${++seq}`;
        try {
          const { svg } = await mermaid.render(id, source);
          return parseSvg(svg);
        } finally {
          // Mermaid leaves its scratch element behind when a diagram fails.
          document.getElementById(`d${id}`)?.remove();
        }
      },
    };
  }

  let figures = 0;

  function diagramFigure(source, n, ui) {
    const info = diagramInfo(source);
    const id = `diagram-${++figures}`;
    const title = info.title ?? `Diagram ${n}: ${info.name}`;
    const caption = h("figcaption", { id: `${id}-title`, class: "diagram-title", text: title });
    const kind = info.name[0].toUpperCase() + info.name.slice(1);
    const desc = h("p", {
      id: `${id}-desc`, class: "visually-hidden",
      text: `${kind}${info.description ? `: ${info.description}` : ""}. Its Mermaid source follows.`,
    });
    const code = h("pre", { id: `${id}-source`, class: "diagram-source" }, h("code", { text: source }));
    const details = h("details", { class: "diagram-source-box" }, h("summary", { text: "Mermaid source" }), code);
    const canvas = h("div", {
      class: "diagram-canvas", role: "img", "aria-labelledby": caption.id, "aria-describedby": `${desc.id} ${code.id}`,
    }, h("p", { class: "diagram-note", text: "Drawing the diagram…" }));
    const error = h("pre", { class: "diagram-error", hidden: true });
    const d = { source, title, info, svg: null };
    const large = h("button", {
      type: "button", class: "btn small", "aria-describedby": caption.id, disabled: true,
      onclick: (e) => ui.openLarge?.(d, e.currentTarget),
    }, "Open large");
    const copySvg = h("button", {
      type: "button", class: "btn small", "aria-describedby": caption.id, disabled: true,
      onclick: (e) => d.svg && copyText(serializeSvg(d.svg), "diagram as SVG", e.currentTarget, ui),
    }, "Copy SVG");
    const copySource = h("button", {
      type: "button", class: "btn small", "aria-describedby": caption.id,
      onclick: (e) => copyText(source, "diagram's Mermaid source", e.currentTarget, ui),
    }, "Copy Mermaid source");
    const actions = h("div", { class: "diagram-actions" }, large, copySvg, copySource);
    const figure = h("figure", { class: "diagram", "data-kind": info.kind || "unknown" },
      caption, canvas, desc, error, actions, details);
    return Object.assign(d, { figure, canvas, error, details, buttons: { large, copySvg, copySource } });
  }

  /// Draws diagram `d` with `renderer`: its SVG, cleaned; or, when its source doesn't parse,
  /// the error with the source open below it.
  async function draw(d, renderer, theme) {
    d.svg = null;
    d.figure.classList.toggle("diagram-broken", false);
    d.error.hidden = true;
    d.canvas.hidden = false;
    d.buttons.large.disabled = true;
    d.buttons.copySvg.disabled = true;
    if (!renderer) {
      d.figure.classList.toggle("diagram-unavailable", true);
      d.canvas.replaceChildren(h("p", { class: "diagram-note", text: NO_MERMAID }));
      d.details.open = true;
      return;
    }
    d.canvas.replaceChildren(h("p", { class: "diagram-note", text: "Drawing the diagram…" }));
    try {
      const svg = sanitizeSvg(await renderer.render(d.source, theme));
      svg.setAttribute("aria-hidden", "true");
      svg.setAttribute("focusable", "false");
      d.canvas.replaceChildren(svg);
      d.svg = svg;
      d.buttons.large.disabled = false;
      d.buttons.copySvg.disabled = false;
    } catch (err) {
      d.figure.classList.toggle("diagram-broken", true);
      d.canvas.replaceChildren();
      d.canvas.hidden = true;
      d.error.textContent = `This diagram doesn't parse: ${message(err)}`;
      d.error.hidden = false;
      d.details.open = true;
    }
  }

  /// Resolves once the reader's page has loaded and the browser has had a turn to show what is
  /// drawn: a document's text shows first, its diagrams after (Mermaid takes a while). The page
  /// that opens the reader shows it once it has loaded.
  function nextTurn() {
    return new Promise((resolve) => {
      const later = () => (typeof setTimeout === "function" ? setTimeout(resolve, 0) : resolve());
      const loading = document.readyState === "loading" || document.readyState === "interactive";
      if (loading && typeof addEventListener === "function") addEventListener("load", later, { once: true });
      else later();
    });
  }

  /// Draws `diagrams` one at a time (Mermaid draws one at once), each after the browser has
  /// had a turn, while `still()` holds.
  async function drawAll(diagrams, renderer, theme, still = () => true) {
    for (const d of diagrams) {
      if (renderer) await nextTurn();
      if (!still()) return;
      await draw(d, renderer, theme);
    }
  }

  function serializeSvg(svg) {
    const copy = svg.cloneNode(true);
    copy.removeAttribute("aria-hidden");
    copy.removeAttribute("focusable");
    return new XMLSerializer().serializeToString(copy);
  }

  async function copyText(text, what, button, ui) {
    let copied = false;
    try {
      await navigator.clipboard.writeText(text);
      copied = true;
    } catch {
      const area = h("textarea", { class: "copy-buffer", readonly: true, "aria-hidden": "true", tabindex: "-1" });
      area.value = text;
      document.body.append(area);
      area.select();
      try {
        copied = document.execCommand("copy");
      } catch {
        copied = false;
      }
      area.remove();
      button?.focus();
    }
    ui.announce?.(copied ? `Copied the ${what}.` : `Couldn't copy the ${what}: open Mermaid source and copy it from there.`);
  }

  // ---------- documents ----------

  function slug(text) {
    return text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-+|-+$/g, "") || "section";
  }

  /// A heading's anchor as GitHub writes it, so a link written for GitHub (doc.md#a-heading)
  /// finds it: lowercase, punctuation dropped, each space a hyphen.
  function anchorOf(text) {
    return text.trim().toLowerCase().replace(/[^\p{L}\p{M}\p{N}\p{Pc} -]/gu, "").replace(/ /g, "-");
  }

  /// Where a link from the document at `from` to `href` leads: { path, anchor } (anchor in
  /// lowercase, "" for none), or null when it leads out of the documents' folder or to another
  /// site.
  function resolveLink(from, href) {
    if (/^[a-z][a-z0-9+.-]*:|^\/\//i.test(href)) return null;
    const decode = (s) => {
      try {
        return decodeURIComponent(s);
      } catch {
        return s;
      }
    };
    const at = href.indexOf("#");
    const file = decode((at < 0 ? href : href.slice(0, at)).replace(/\?.*$/, ""));
    const anchor = at < 0 ? "" : decode(href.slice(at + 1)).toLowerCase();
    if (!file) return { path: from, anchor };
    const parts = file.startsWith("/") ? [] : from.split("/").slice(0, -1);
    for (const part of file.split("/")) {
      if (!part || part === ".") continue;
      if (part !== "..") parts.push(part);
      else if (parts.pop() === undefined) return null;
    }
    return { path: parts.join("/"), anchor };
  }

  // The longest word a table's column keeps whole: a longer run, such as an address, may break.
  const LONGEST_CELL_WORD = 48;

  /// Keeps the words of a table's cell `node` whole (#1395). A narrow column breaks a word
  /// after its hyphen or slash ("Tenant-" over "wide"), which overflow-wrap can't stop: each
  /// such word goes in a .cell-word span that never wraps, so its column is as wide as the
  /// word. A web address (.ext-url) may still break.
  function keepWords(node) {
    const parts = [];
    let changed = false;
    for (const child of [...node.childNodes]) {
      if (child.localName) {
        if (!String(child.getAttribute("class") ?? "").split(/\s+/).includes("ext-url")) keepWords(child);
        parts.push(child);
        continue;
      }
      const text = child.textContent;
      let last = 0;
      for (const m of text.matchAll(/\S+/g)) {
        if (m[0].length > LONGEST_CELL_WORD || !/\S[-/\u2010\u2013]\S/.test(m[0])) continue;
        if (m.index > last) parts.push(text.slice(last, m.index));
        parts.push(h("span", { class: "cell-word", text: m[0] }));
        last = m.index + m[0].length;
      }
      if (!last) parts.push(child);
      else {
        if (last < text.length) parts.push(text.slice(last));
        changed = true;
      }
    }
    if (changed) node.replaceChildren(...parts);
  }

  /// Read only empty anchors in rendered prose, never code or diagram source. No HTML is parsed.
  function explicitAnchors(root) {
    const empty = /<a\s+id\s*=\s*(["'])([^"'<>\s]+)\1\s*><\/a>/gi;
    function collect(node, names) {
      for (const child of node.childNodes) {
        if (child.nodeType === 3 && child.data.includes("<")) {
          child.data = child.data.replace(empty, (_, quote, name) => {
            names.push(name.toLowerCase());
            return "";
          });
        } else if (child.localName === "strong" || child.localName === "em") {
          collect(child, names);
        }
      }
    }
    const targets = new Map();
    // Walk backwards so consecutive anchor-only paragraphs all point to the next visible block.
    const blocks = root.querySelectorAll("p, li, th, td, h1, h2, h3, h4, h5, h6");
    for (const block of [...blocks].reverse()) {
      if (block.closest("figure")) continue;
      const names = [];
      collect(block, names);
      if (!names.length) continue;
      let target = block;
      if (block.localName === "p" && !block.children.length && !block.textContent.trim() && block.nextElementSibling) {
        target = block.nextElementSibling;
        block.remove();
      }
      for (const name of names) targets.set(name, target);
    }
    return targets;
  }

  /// `text` (Markdown) as a document: its element, its outline (headings with ids and their
  /// GitHub anchors), its diagrams (a figure per ```mermaid block) and `drawn`, which resolves
  /// once they are drawn with `renderer` (Mermaid; null when this build has none). `link(href,
  /// label)` makes a link to anything but a web address (another document) the node it returns.
  function renderDocument(text, { renderer = null, theme = "light", still, ui = {}, link } = {}) {
    const outline = [];
    const diagrams = [];
    const root = renderMarkdown(text, {
      outline,
      link,
      fence: (lang, code) => {
        if (lang.toLowerCase() !== "mermaid") return null;
        const d = diagramFigure(code, diagrams.length + 1, ui);
        diagrams.push(d);
        return d.figure;
      },
    });
    root.className = "md doc-body";
    const targets = explicitAnchors(root);
    const used = new Map();
    const anchors = new Map();
    for (const entry of outline) {
      entry.text = entry.node.textContent;
      const base = `h-${slug(entry.text)}`;
      const n = (used.get(base) ?? 0) + 1;
      used.set(base, n);
      entry.id = n === 1 ? base : `${base}-${n}`;
      entry.node.id = entry.id;
      // GitHub numbers a repeated heading's anchor: a-heading, a-heading-1, …
      const anchor = anchorOf(entry.text);
      const seen = anchors.get(anchor) ?? 0;
      anchors.set(anchor, seen + 1);
      entry.anchor = seen ? `${anchor}-${seen}` : anchor;
      if (entry.anchor && !targets.has(entry.anchor)) targets.set(entry.anchor, entry.node);
    }
    for (const [name, node] of targets) {
      if (!node.id) node.id = `doc-anchor-${name}`;
    }
    // A link would leave the sandbox, which can't open one: its address shows beside its text,
    // or alone when it is its text (an autolink, <https://…>).
    for (const a of root.querySelectorAll("a")) {
      const href = a.getAttribute("href");
      a.replaceWith(a.textContent === href
        ? h("span", { class: "ext-link ext-url", text: href })
        : h("span", { class: "ext-link" }, a.textContent, " ", h("span", { class: "ext-url", text: `<${href}>` })));
    }
    // A table as wide as its columns' words needs scrolls in its own box, which takes the focus
    // so the keyboard scrolls it too.
    for (const wrap of root.querySelectorAll(".table-wrap")) {
      const heads = [...wrap.querySelectorAll("th")].map((th) => th.textContent.trim()).filter(Boolean);
      wrap.setAttribute("tabindex", "0");
      wrap.setAttribute("role", "region");
      wrap.setAttribute("aria-label", heads.length ? `Table: ${heads.join(", ")}` : "Table");
      for (const cell of wrap.querySelectorAll("th, td")) keepWords(cell);
    }
    const drawn = drawAll(diagrams, renderer, theme, still);
    return { root, outline, targets, diagrams, drawn };
  }

  const docTitle = (doc) => doc.text?.match(/^#\s+(.+?)\s*#*\s*$/m)?.[1] ?? doc.path.split("/").pop();
  const size = (doc) => `${(doc.bytes / 1e6).toFixed(1)} MB`;

  function snippet(text, at, length) {
    const start = Math.max(0, at - 40);
    const end = Math.min(text.length, at + length + 60);
    return `${start ? "…" : ""}${text.slice(start, end).replace(/\s+/g, " ").trim()}${end < text.length ? "…" : ""}`;
  }

  /// The documents that hold `query` (any case), in their order, each with a snippet.
  function search(docs, query) {
    const q = query.trim().toLowerCase();
    if (!q) return [];
    const found = [];
    for (const doc of docs) {
      const lower = (doc.text ?? "").toLowerCase();
      const at = lower.indexOf(q);
      if (at < 0 && !doc.path.toLowerCase().includes(q)) continue;
      let count = 0;
      for (let i = lower.indexOf(q); i >= 0; i = lower.indexOf(q, i + q.length)) count++;
      found.push({ doc, count, snippet: at < 0 ? "" : snippet(doc.text, at, q.length) });
    }
    return found;
  }

  function themeFromHash(hash) {
    return /(?:^#|&)theme=(dark|light)(?:&|$)/.exec(hash ?? "")?.[1] ?? null;
  }

  // ---------- the reader ----------

  /// `read(path)` supplies the text on first open unless the document already has it.
  function start(root, data, { renderer = null, read } = {}) {
    const docs = (Array.isArray(data?.documents) ? data.documents : [])
      .filter((d) => typeof d?.path === "string")
      .map((d) => ({ ...d, title: docTitle(d) }));
    const limit = `${data?.limit_bytes / 2 ** 20} MiB per document`;
    const notShown = (doc) => `not shown: ${size(doc)}, over the view's ${limit}`;
    const summary = h("p", { class: "muted small" });
    function updateSummary() {
      const n = data.total ?? docs.length;
      const listed = docs.length < n ? `${docs.length.toLocaleString("en-US")} of ` : "";
      const large = docs.filter((doc) => doc.too_large).length;
      const leftOut = data.left_out ?? [];
      summary.textContent = [data.source,
        `${listed}${n.toLocaleString("en-US")} document${n === 1 ? "" : "s"}${listed ? " listed" : ""}`,
        leftOut.length ? `left out: ${leftOut.join("; ")}` : "",
        large ? `${large} too large to open` : "", "read only"].filter(Boolean).join(" · ");
    }
    updateSummary();
    // A model's review of the documents (#1041): its findings show beside their documents.
    const review = typeof data?.review === "string" ? data.review : "review/ai-review.md";
    const findings = (Array.isArray(data?.findings) ? data.findings : [])
      .filter((f) => f && ["id", "title", "document", "place", "suggestion"].every((k) => typeof f[k] === "string"));
    let current = null;
    let shown = null;
    let generation = 0;
    const osDark = typeof matchMedia === "function" ? matchMedia("(prefers-color-scheme: dark)") : null;
    const theme = () => themeFromHash(typeof location === "object" ? location.hash : "") ?? (osDark?.matches ? "dark" : "light");
    const applyTheme = () => { document.documentElement.dataset.theme = theme(); };
    applyTheme();

    const status = h("p", { class: "reader-status visually-hidden", role: "status" });
    const loading = h("p", { class: "small", role: "status" });
    const error = h("p", { class: "form-error", role: "alert" });
    const announce = (text) => {
      status.textContent = "";
      status.textContent = text;
    };

    // The large view of a diagram.
    const largeTitle = h("h2", { id: "diagram-large-title" });
    const zoomValue = h("span", { class: "zoom-value", "aria-live": "polite" });
    const stage = h("div", {
      class: "diagram-stage", tabindex: "0", role: "img", "aria-labelledby": "diagram-large-title",
      "aria-describedby": "diagram-large-source",
    });
    const largeSource = h("pre", { id: "diagram-large-source", class: "visually-hidden" });
    let large = null;
    let scale = 1;
    let returnTo = null;
    const zoom = (to) => {
      scale = Math.min(4, Math.max(0.25, to));
      const svg = stage.firstElementChild ?? stage.children?.[0];
      const box = String(svg?.getAttribute("viewBox") ?? "").split(/[\s,]+/).map(Number);
      if (svg && box.length === 4 && box.every(Number.isFinite)) {
        svg.setAttribute("width", String(Math.round(box[2] * scale)));
        svg.setAttribute("height", String(Math.round(box[3] * scale)));
      }
      zoomValue.textContent = `${Math.round(scale * 100)}%`;
    };
    const dialog = h("dialog", { class: "diagram-dialog", "aria-labelledby": "diagram-large-title" },
      h("div", { class: "dialog-head" }, largeTitle,
        h("div", { class: "zoom", role: "group", "aria-label": "Zoom" },
          h("button", { type: "button", class: "btn small", "aria-keyshortcuts": "-", onclick: () => zoom(scale / 1.25) }, "Zoom out"),
          zoomValue,
          h("button", { type: "button", class: "btn small", "aria-keyshortcuts": "+", onclick: () => zoom(scale * 1.25) }, "Zoom in"),
          h("button", { type: "button", class: "btn small", "aria-keyshortcuts": "0", onclick: () => zoom(1) }, "Actual size")),
        h("div", { class: "dialog-actions" },
          h("button", { type: "button", class: "btn small", onclick: (e) => large?.svg && copyText(serializeSvg(large.svg), "diagram as SVG", e.currentTarget, ui) }, "Copy SVG"),
          h("button", { type: "button", class: "btn small", onclick: (e) => large && copyText(large.source, "diagram's Mermaid source", e.currentTarget, ui) }, "Copy Mermaid source"),
          h("button", { type: "button", class: "btn small primary", onclick: () => dialog.close() }, "Close"))),
      stage, largeSource,
      h("p", { class: "muted small", text: "+ and − zoom in and out, 0 shows it at its actual size, Escape closes." }));
    dialog.addEventListener("keydown", (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey || e.target?.localName === "input") return;
      if (e.key === "+" || e.key === "=") zoom(scale * 1.25);
      else if (e.key === "-" || e.key === "_") zoom(scale / 1.25);
      else if (e.key === "0") zoom(1);
      else return;
      e.preventDefault();
    });
    dialog.addEventListener("close", () => {
      stage.replaceChildren();
      large = null;
      // The page stays where it was behind the dialog, though its opener is partly out of view (#4551).
      if (returnTo?.isConnected) returnTo.focus({ preventScroll: true });
    });
    const ui = {
      announce,
      openLarge(d, button) {
        if (!d.svg) return;
        large = d;
        returnTo = button;
        largeTitle.textContent = d.title;
        largeSource.textContent = d.source;
        const svg = d.svg.cloneNode(true);
        svg.removeAttribute("style");
        stage.replaceChildren(svg);
        zoom(1);
        dialog.showModal();
        stage.focus();
      },
    };

    // The documents' tree.
    const buttons = new Map();
    const byPath = new Map(docs.map((doc) => [doc.path, doc]));
    /// A link in `from` to `href` (a path, #anchor or both): a button that opens the document
    /// it names in the reader, at the target it names; to anything else (a folder, a file that
    /// isn't one of the documents) its text with its address.
    const docLink = (from, href, label) => {
      const target = resolveLink(from.path, href);
      // Some authors write a repository path (docs/page.md) even from within docs/.
      let doc = target && byPath.get(target.path);
      if (target && !doc) {
        const repo = data.project ? `${from.path.split("/").slice(0, 2).join("/")}/` : "";
        const file = resolveLink("", href);
        if (file) doc = byPath.get(repo + file.path);
      }
      if (!doc) return h("span", { class: "ext-link" }, label, " ", h("span", { class: "ext-url", text: `<${href}>` }));
      if (doc.too_large) {
        return h("span", {}, label, h("span", { class: "muted", text: ` (${notShown(doc)})` }));
      }
      return h("button", {
        type: "button", class: "doc-xref", "data-path": doc.path, "data-anchor": target.anchor || null,
        onclick: (e) => follow(doc, target.anchor, e.currentTarget),
      }, label);
    };
    const labelButton = (b, doc) => {
      const name = doc.path.split("/").pop();
      const count = (doc.path === review ? findings : findings.filter((f) => f.document === doc.path)).length;
      b.replaceChildren(h("span", { class: "doc-link-title", text: doc.title }));
      if (doc.title !== name) b.append(h("span", { class: "doc-link-file", text: name }));
      if (doc.too_large) b.append(h("span", { class: "badge", text: `Too large · ${size(doc)}` }));
      if (count) b.append(h("span", { class: "doc-link-findings", text: `${count} review finding${count === 1 ? "" : "s"}` }));
    };
    const docButton = (doc) => {
      const b = h("button", {
        type: "button", class: "doc-link", "data-path": doc.path,
        onclick: () => open(doc),
      });
      labelButton(b, doc);
      buttons.set(doc.path, b);
      return b;
    };
    const folder = () => ({ folders: new Map(), docs: [] });
    const rootFolder = folder();
    for (const doc of docs) {
      let f = rootFolder;
      for (const part of doc.path.split("/").slice(0, -1)) {
        if (!f.folders.has(part)) f.folders.set(part, folder());
        f = f.folders.get(part);
      }
      f.docs.push(doc);
    }
    const list = (f) => h("ul", { class: "tree-list" },
      ...f.docs.map((doc) => h("li", {}, docButton(doc))),
      ...[...f.folders].map(([name, sub]) => h("li", {},
        h("details", { class: "tree-folder", open: true }, h("summary", { text: `${name}/` }), list(sub)))));

    // Search.
    const query = h("input", {
      id: "doc-search", type: "search", spellcheck: "false", autocomplete: "off",
      "aria-describedby": "doc-search-hint", "aria-controls": "doc-search-results",
    });
    const count = h("p", { class: "muted small", role: "status", id: "doc-search-count" });
    const results = h("ul", { class: "search-results", id: "doc-search-results" });
    let found = [];
    const showResults = () => {
      found = search(docs, query.value);
      const q = query.value.trim();
      count.textContent = !q ? "" : found.length === 1 ? "1 document matches" : found.length ? `${found.length} documents match` : "No document matches";
      results.replaceChildren(...found.map((r) => h("li", {},
        h("button", { type: "button", class: "search-result", onclick: (e) => open(r.doc, { find: q, button: e.currentTarget }) },
          h("span", { class: "doc-link-title", text: r.doc.path }),
          h("span", { class: "muted small", text: r.count ? `${r.count} match${r.count === 1 ? "" : "es"}: ${r.snippet}` : "Path matches" })))));
    };
    query.addEventListener("input", showResults);
    query.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && found.length) {
        e.preventDefault();
        open(found[0].doc, { find: query.value.trim() });
      } else if (e.key === "Escape" && query.value) {
        e.preventDefault();
        query.value = "";
        showResults();
      }
    });

    const article = h("main", { class: "reader-main", id: "doc", tabindex: "-1", "aria-labelledby": "doc-path" });
    const toc = h("nav", { class: "reader-toc", "aria-label": "On this page" });
    const findingsBox = h("section", { class: "reader-findings", "aria-labelledby": "findings-head", hidden: true });
    const tree = h("nav", { class: "reader-tree", "aria-label": "Documents" }, docs.length
      ? list(rootFolder)
      : h("p", { class: "muted small", text: "There are no documents here." }));

    /// The review's findings beside `doc`: those about it, or on the review itself, all of
    /// them, each with a way to its section or its document.
    function showFindings(doc) {
      const own = doc.path === review ? findings : findings.filter((f) => f.document === doc.path);
      findingsBox.hidden = !own.length;
      if (!own.length) {
        findingsBox.replaceChildren();
        return;
      }
      const heading = (place) => {
        const want = place.toLowerCase();
        return want ? shown.outline.find((o) => o.text.toLowerCase().includes(want)) : null;
      };
      findingsBox.replaceChildren(
        h("h2", { class: "side-head", id: "findings-head", text: `Review findings (${own.length})` }),
        h("p", { class: "muted small", text: doc.path === review ? "Every finding of this review." : `From ${review}.` }),
        h("ul", { class: "findings-list" }, ...own.map((f) => {
          const target = doc.path === review ? docs.find((d) => d.path === f.document) : null;
          const section = doc.path === review ? null : heading(f.place);
          return h("li", { class: "finding", "data-severity": f.severity || "unrated" },
            h("p", { class: "finding-head" },
              h("span", { class: "finding-severity", text: f.severity || "unrated" }), " ",
              h("strong", { text: `${f.id}: ` }), f.title),
            h("p", { class: "muted small", text: `Where: ${f.place ? `${f.document} › ${f.place}` : f.document}${f.product ? " · the product should change" : ""}` }),
            h("p", { class: "finding-suggestion", text: `Suggestion: ${f.suggestion}` }),
            section ? h("button", { type: "button", class: "btn small", "aria-label": `Go to ${section.text} (${f.id})`, onclick: () => goTo(section.node) }, "Go to the section") : null,
            target ? h("button", { type: "button", class: "btn small", "aria-label": `Open ${target.path} (${f.id})`, onclick: (e) => open(target, { button: e.currentTarget }) }, `Open ${target.path}`) : null);
        })));
    }

    async function load(doc) {
      if (!read) throw new Error("Use Show documents to open this view again.");
      const answer = await read(doc.path);
      if (answer?.path !== doc.path || (!answer.too_large && typeof answer.text !== "string")) {
        throw new Error("The agent didn't return the requested document.");
      }
      if (answer.too_large) {
        doc.too_large = true;
        doc.bytes = answer.bytes;
        updateSummary();
      } else {
        doc.text = answer.text;
        doc.title = docTitle(doc);
        if (query.value.trim()) showResults();
      }
      labelButton(buttons.get(doc.path), doc);
    }

    // Keep the previous document usable while reading. A later choice wins, even if the
    // first read finishes last. Its text still belongs to this view's cache.
    let navigation = 0;
    function navigate() {
      error.replaceChildren();
      loading.textContent = "";
      return ++navigation;
    }

    async function open(doc, { focus = true, find = "", anchor = "", button = buttons.get(doc.path) } = {}) {
      if (button?.getAttribute("aria-disabled") === "true") return;
      const ticket = navigate();
      if (!doc.too_large && typeof doc.text !== "string") {
        loading.textContent = `Loading ${doc.path}…`;
        const busy = h("span", { text: " Loading…" });
        button.setAttribute("aria-disabled", "true");
        button.append(busy);
        try {
          doc.reading ??= load(doc).finally(() => { delete doc.reading; });
          await doc.reading;
        } catch (err) {
          if (ticket === navigation) {
            error.replaceChildren(h("strong", { text: "Error: " }), `Couldn't open ${doc.path}: ${message(err)}`);
          }
          return;
        } finally {
          busy.remove();
          button.removeAttribute("aria-disabled");
          if (ticket === navigation) loading.textContent = "";
        }
        if (ticket !== navigation) return;
      }
      current = doc;
      const g = ++generation;
      for (const [path, b] of buttons) {
        if (path === doc.path) b.setAttribute("aria-current", "page");
        else b.removeAttribute("aria-current");
      }
      const path = h("p", { class: "doc-path", id: "doc-path", text: doc.path });
      article.scrollTop = 0;
      if (doc.too_large) {
        shown = null;
        article.replaceChildren(path, h("p", { text: notShown(doc) }));
        toc.replaceChildren();
        findingsBox.hidden = true;
        if (focus) article.focus();
        return;
      }
      shown = renderDocument(doc.text, {
        renderer, theme: theme(), still: () => g === generation, ui,
        link: (href, label) => docLink(doc, href, label),
      });
      article.replaceChildren(path, shown.root);
      const levels = shown.outline.map((o) => o.level);
      const base = levels.length ? Math.min(...levels) : 1;
      const entries = shown.outline.filter((o) => o.level - base < 3);
      toc.replaceChildren(h("h2", { class: "side-head", text: "On this page" }), entries.length
        ? h("ul", { class: "toc-list" }, ...entries.map((o) => h("li", { class: `toc-l${o.level - base + 1}` },
          h("button", { type: "button", class: "toc-link", onclick: () => goTo(o.node) }, o.text))))
        : h("p", { class: "muted small", text: "This document has no headings." }));
      showFindings(doc);
      const hit = find ? [...shown.root.querySelectorAll("h1, h2, h3, h4, h5, h6, p, li, td, th, pre, figcaption")]
        .find((n) => n.textContent.toLowerCase().includes(find.toLowerCase())) : null;
      const at = shown.targets.get(anchor);
      if (hit) {
        hit.classList.toggle("search-hit", true);
        goTo(hit);
      } else if (at) goTo(at);
      else if (focus) article.focus();
      return shown;
    }

    /// Draw another document first; within the one shown, go straight to the target or the start.
    function follow(doc, anchor, button) {
      if (doc !== current) return open(doc, { anchor, button });
      const at = shown.targets.get(anchor);
      if (at) goTo(at);
      else {
        navigate();
        article.scrollTop = 0;
        article.focus();
      }
    }

    function goTo(node) {
      navigate();
      node.setAttribute("tabindex", "-1");
      node.scrollIntoView?.({ block: "start" });
      node.focus();
    }

    // A button, not a link to #doc: the reader never changes its address (its #theme=).
    root.replaceChildren(
      h("button", { type: "button", class: "skip-link", onclick: () => article.focus() }, "Skip to the document"),
      h("header", { class: "reader-head" },
        h("p", { class: "reader-title", text: data?.title || "Documents" }),
        summary, loading, error),
      h("aside", { class: "reader-side" },
        h("div", { class: "search", role: "search" },
          h("label", { for: "doc-search", text: "Search the documents" }), query,
          h("p", { class: "muted small", id: "doc-search-hint" },
            docs.some((d) => d.text == null) ? "Search paths and the text of documents you've opened. " : "",
            "Enter opens the first match; Escape clears."),
          count, results),
        tree),
      article, h("div", { class: "reader-right" }, findingsBox, toc), status, dialog);

    const redraw = () => {
      applyTheme();
      if (!shown) return;
      const g = ++generation;
      shown.drawn = drawAll(shown.diagrams, renderer, theme(), () => g === generation);
    };
    if (typeof addEventListener === "function") addEventListener("hashchange", redraw);
    osDark?.addEventListener?.("change", redraw);

    // Only the first document is drawn now, its diagrams once the page shows it; each other one
    // is drawn when it is opened (from the list, a search, a finding or a link in a document),
    // never all at once.
    if (docs.length) open(docs.find((d) => d.path === "README.md") ?? docs[0], { focus: false });
    return { open, search: (q) => search(docs, q), get current() { return current; }, get shown() { return shown; }, ui };
  }

  // The sandbox has no API access. Only accept a port from the agent's page, and use a
  // separate reply port per read so overlapping opens can finish in either order.
  function connect(root, renderer) {
    const disconnected = "Can't reach the Documents view. Use Show documents to open it again.";
    const timer = setTimeout(() => {
      root.replaceChildren(h("p", { class: "form-error", role: "alert", text: disconnected }));
    }, 15000);
    function receive(event) {
      if (event.origin !== location.origin || event.data !== "proofkin-documents" || !event.ports[0]) return;
      removeEventListener("message", receive);
      const port = event.ports[0];
      const read = (path) => new Promise((resolve, reject) => {
        const { port1, port2 } = new MessageChannel();
        // The host's API timeout is ten minutes. Also handle the host tab going away.
        const timeout = setTimeout(() => {
          port1.close();
          reject(new Error(disconnected));
        }, 11 * 60 * 1000);
        port1.onmessage = ({ data }) => {
          clearTimeout(timeout);
          port1.close();
          if (data?.error) reject(new Error(data.error));
          else resolve(data);
        };
        port.postMessage(path, [port2]);
      });
      port.onmessage = ({ data }) => {
        clearTimeout(timer);
        start(root, data, { renderer, read });
      };
      port.postMessage(location.pathname);
    }
    addEventListener("message", receive);
  }

  const root = typeof document !== "undefined" && document.getElementById?.("docs-root");
  if (root) {
    const renderer = mermaidRenderer(globalThis.mermaid);
    if (typeof location === "object" && location.hash.includes("&on-demand")) {
      connect(root, renderer);
    } else {
      let data;
      try {
        data = JSON.parse(document.getElementById("docs-data").textContent);
      } catch {
        root.replaceChildren(h("p", { class: "form-error", role: "alert", text: "Couldn't read the document list." }));
      }
      if (data) start(root, data, { renderer });
    }
  }

  return { diagramInfo, sanitizeSvg, mermaidRenderer, renderDocument, search, start, themeFromHash, NO_MERMAID };
})();
