// Cases for the Markdown the Documents reader shows (#1403), run by tests/ui.rs in node, a
// section each. ui/markdown.js and ui/docs-reader.js run on the fake page of
// tests/fake-page.cjs, as the documents sandbox runs them:
// - `bold`: a link inside **bold** or *italic* is a link; the README's bold "New here?" line
//   shows its link to the get-started guide as a link, not as raw Markdown;
// - `autolink`: <https://…> is a link to that address, shown without its brackets;
// - `table`: the README's provider table keeps its first column's words whole: its cells
//   don't break inside a word, at a hyphen or a slash either, and the table scrolls in its
//   own box when it is wider than the page;
// - `links`: a relative link between documents opens the other document in the reader, drawn
//   first, at the heading it names (its GitHub anchor);
// - `diagram`: the pane that scrolls a document holds its diagrams' descriptions, which only a
//   screen reader hears, so they don't stretch the page (#3694).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, document, fire } = require("./fake-page.cjs");

const source = (file) => fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8");
const section = process.argv[2];

const context = vm.createContext({ document, console });
vm.runInContext(source("markdown.js"), context, { filename: "markdown.js" });
vm.runInContext(source("docs-reader.js"), context, { filename: "docs-reader.js" });
const docsReader = vm.runInContext("docsReader", context);
const { renderMarkdown } = context;

const all = (node) => [node, ...node.children.flatMap(all)];
const named = (node, tag) => all(node).filter((n) => n.localName === tag);

// README.md's lines these cases are about, as it writes them.
const NEW_HERE = [
  "**New here? [Use Proofkin on your repository in 10 minutes](docs/get-started.md).** It",
  "takes you from installing to the first plan on your own repository: **Get started** in the",
  "web UI, or `proofkin start` in a terminal.",
].join("\n");
const PROVIDERS = [
  "| Provider | SDK | How it is used |",
  "| --- | --- | --- |",
  "| `copilot` | [GitHub Copilot SDK for Rust](https://github.com/github/copilot-sdk/tree/main/rust) (`copilot-sdk` crate, official) | Native Rust, drives the Copilot CLI over JSON-RPC (protocol v4) |",
  "| `claude` | [Claude Agent SDK](https://github.com/anthropics/claude-agent-sdk-typescript) (`@anthropic-ai/claude-agent-sdk`, official) | Via the Node bridge in [bridge/](bridge/) |",
  "| `codex` | [OpenAI Codex SDK](https://github.com/openai/codex/tree/main/sdk/typescript) (`@openai/codex-sdk`, official) | Via the Node bridge in [bridge/](bridge/) |",
].join("\n");

function bold() {
  // A web link in bold or italic is a link.
  const web = renderMarkdown("**New here? [the guide](https://example.com/guide).** Then *see [more](https://example.com/more)*.");
  const [strong] = named(web, "strong");
  const [em] = named(web, "em");
  assert.ok(strong && em);
  assert.equal(strong.textContent, "New here? the guide.");
  assert.deepEqual(named(strong, "a").map((a) => [a.textContent, a.getAttribute("href"), a.className]),
    [["the guide", "https://example.com/guide", "md-link"]]);
  assert.deepEqual(named(em, "a").map((a) => a.getAttribute("href")), ["https://example.com/more"]);
  assert.ok(!web.textContent.includes("]("), web.textContent);
  // Code and **bold** inside bold and italic still read as before.
  const signed = renderMarkdown("**Model `x`** and *@bob*");
  assert.deepEqual(named(named(signed, "strong")[0], "code").map((c) => c.textContent), ["x"]);
  assert.equal(named(signed, "em")[0].textContent, "@bob");

  // Elsewhere in the page a link to a path stays as written: only a web address is a link.
  const app = renderMarkdown(NEW_HERE);
  assert.deepEqual(named(app, "a"), []);
  assert.ok(app.textContent.includes("[Use Proofkin on your repository in 10 minutes](docs/get-started.md)"));

  // The reader: the README's bold line links to the guide, in its bold, with its text only.
  const root = new Element("div");
  document.body.append(root);
  docsReader.start(root, {
    title: "Proofkin",
    documents: [
      { path: "README.md", text: `# Proofkin\n\n${NEW_HERE}\n` },
      { path: "docs/get-started.md", text: "# Get started\n\nInstall it." },
    ],
  });
  const doc = root.querySelector("#doc");
  const link = doc.querySelector(".doc-xref");
  assert.ok(link, "the guide's link is a link");
  assert.equal(link.localName, "button");
  assert.equal(link.getAttribute("type"), "button");
  assert.equal(link.textContent, "Use Proofkin on your repository in 10 minutes");
  assert.equal(link.getAttribute("data-path"), "docs/get-started.md");
  assert.equal(link.parentNode.localName, "strong");
  assert.equal(link.parentNode.textContent, "New here? Use Proofkin on your repository in 10 minutes.");
  const p = named(doc, "p").find((n) => n.textContent.startsWith("New here?"));
  assert.equal(p.textContent, "New here? Use Proofkin on your repository in 10 minutes. It takes you from installing to the "
    + "first plan on your own repository: Get started in the web UI, or proofkin start in a terminal.");
  assert.deepEqual(named(p, "strong").map((s) => s.textContent), ["New here? Use Proofkin on your repository in 10 minutes.", "Get started"]);
  console.log("ok: a link in bold or italic is a link, and the README's New here? line links to the guide");
}

function autolink() {
  // <https://…> is a link to that address, its text the address without its brackets.
  const md = renderMarkdown("Agents connect with <https://iroh.computer> (encrypted QUIC). **<http://example.com/a?b=1>**");
  const links = named(md, "a");
  assert.deepEqual(links.map((a) => [a.textContent, a.getAttribute("href"), a.className, a.getAttribute("target"), a.getAttribute("rel")]), [
    ["https://iroh.computer", "https://iroh.computer", "md-link", "_blank", "noopener noreferrer"],
    ["http://example.com/a?b=1", "http://example.com/a?b=1", "md-link", "_blank", "noopener noreferrer"],
  ]);
  assert.equal(links[0].getAttribute("aria-label"), "https://iroh.computer (opens a new tab)");
  assert.equal(links[1].parentNode.localName, "strong");
  assert.equal(md.textContent, "Agents connect with https://iroh.computer (encrypted QUIC). http://example.com/a?b=1");
  // Only a web address: other brackets, and an address with a quote or a space, stay text.
  const kept = renderMarkdown('<img src=x> <javascript:alert(1)> <https://x" onclick="y> <https://a b>');
  assert.deepEqual(named(kept, "a"), []);
  assert.equal(kept.textContent, '<img src=x> <javascript:alert(1)> <https://x" onclick="y> <https://a b>');

  // The reader, whose sandbox opens no link, shows the address once, without brackets.
  const shown = docsReader.renderDocument("Agents connect with <https://iroh.computer> (encrypted QUIC).");
  assert.deepEqual(named(shown.root, "a"), []);
  assert.equal(shown.root.textContent, "Agents connect with https://iroh.computer (encrypted QUIC).");
  assert.deepEqual(shown.root.querySelectorAll(".ext-url").map((s) => s.textContent), ["https://iroh.computer"]);
  // A link with its own text still shows its address beside it.
  const titled = docsReader.renderDocument("With [iroh](https://iroh.computer).");
  assert.equal(titled.root.textContent, "With iroh <https://iroh.computer>.");
  console.log("ok: an autolink is a link to its address, shown without its brackets");
}

function table() {
  const shown = docsReader.renderDocument(PROVIDERS);
  const [wrap] = shown.root.querySelectorAll(".table-wrap");
  assert.ok(wrap, "the table is in its own box");
  const [tbl] = named(wrap, "table");
  assert.deepEqual(named(tbl, "th").map((th) => th.textContent), ["Provider", "SDK", "How it is used"]);
  const rows = named(tbl, "tbody")[0].children;
  assert.deepEqual(rows.map((r) => r.children[0].textContent), ["copilot", "claude", "codex"]);
  assert.ok(rows.every((r) => r.children[0].children[0]?.localName === "code"));
  assert.equal(rows[0].children[1].textContent,
    "GitHub Copilot SDK for Rust <https://github.com/github/copilot-sdk/tree/main/rust> (copilot-sdk crate, official)");
  // The box scrolls when the table is wider than the page, by keyboard too.
  assert.equal(wrap.getAttribute("tabindex"), "0");
  assert.equal(wrap.getAttribute("role"), "region");
  assert.equal(wrap.getAttribute("aria-label"), "Table: Provider, SDK, How it is used");

  // A narrow column would break a word after its hyphen or slash ("Tenant-" over "wide"): each
  // such word is in a .cell-word that never wraps, in code and bold too, with the cell's text as
  // written. An address may still break, and so may a run longer than a line.
  const cellWords = (node) => all(node).filter((n) => n.className === "cell-word").map((n) => n.textContent);
  assert.deepEqual(cellWords(rows[0]), ["copilot-sdk", "JSON-RPC"]);
  // Drawn without the reader's links, [bridge/](bridge/) stays text, whole too.
  assert.deepEqual(cellWords(rows[1]), ["@anthropic-ai/claude-agent-sdk", "[bridge/](bridge/)"]);
  const long = `${"a".repeat(30)}-${"b".repeat(30)}`;
  const notes = docsReader.renderDocument([
    "| Provider | Sign-in | Notes |",
    "| --- | --- | --- |",
    `| Microsoft Entra ID | OpenID Connect | Tenant-wide consent, **read/write** and \`read-only\`; see <https://example.com/a-b>; ${long} |`,
  ].join("\n"));
  const [head, cell] = [named(notes.root, "th")[1], named(notes.root, "td")[2]];
  assert.deepEqual(cellWords(head), ["Sign-in"]);
  assert.equal(head.textContent, "Sign-in");
  assert.deepEqual(cellWords(cell), ["Tenant-wide", "read/write", "read-only"]);
  assert.equal(cell.textContent, `Tenant-wide consent, read/write and read-only; see https://example.com/a-b; ${long}`);
  assert.equal(named(cell, "strong")[0].children[0].className, "cell-word");
  assert.equal(named(cell, "code")[0].children[0].className, "cell-word");
  assert.deepEqual(cellWords(named(notes.root, "td")[0]), []);
  // Prose outside a table wraps as before.
  assert.deepEqual(cellWords(docsReader.renderDocument("Sign-in with a Tenant-wide account.").root), []);

  // The reader's stylesheet: the document may break a long word anywhere, but a table's cells
  // keep their words whole, so its first column is as wide as "Provider" and "copilot" (it
  // showed "Provi"); only an address in a cell may break. The table takes the width its
  // columns need, and its box scrolls.
  const css = source("docs-reader.css");
  const rule = (selector) => {
    const at = css.indexOf(`\n${selector} {`);
    assert.ok(at >= 0, `docs-reader.css has a rule for ${selector}`);
    return css.slice(css.indexOf("{", at) + 1, css.indexOf("}", at));
  };
  assert.match(rule(".doc-body"), /overflow-wrap: anywhere;/);
  assert.match(rule(".doc-body th, .doc-body td"), /overflow-wrap: normal;/);
  assert.match(rule(".doc-body .cell-word"), /white-space: nowrap;/);
  assert.match(rule(".doc-body :is(th, td) .ext-url"), /overflow-wrap: anywhere;/);
  assert.match(rule(".doc-body .table-wrap"), /overflow-x: auto;/);
  assert.doesNotMatch(rule(".doc-body table"), /width|table-layout/);
  assert.doesNotMatch(css, /word-break:\s*break-all/);
  console.log("ok: the README's provider table keeps its words whole and scrolls in its own box");
}

async function links() {
  // Each document the reader draws, as it asks ui/markdown.js to draw it.
  const rendered = [];
  const markdown = context.renderMarkdown;
  context.renderMarkdown = (text, refs) => {
    rendered.push(text);
    return markdown(text, refs);
  };
  const readme = [
    "# Proofkin",
    "",
    NEW_HERE,
    "",
    "## Internet P2P",
    "",
    "Keys: [Rotating and revoking keys](#rotating-and-revoking-keys). The bridge: [bridge/](bridge/).",
    "When a worker fails: [A worker that can't build](docs/troubleshooting.md#a-worker-that-cant-build).",
    "",
    "## Rotating and revoking keys",
    "",
    "Text.",
  ].join("\n");
  const guide = "# Get started\n\n## Install\n\nText.\n\nBack to [the README's P2P part](../README.md#internet-p2p).";
  const trouble = "# Troubleshooting\n\n## Slow work\n\nText.\n\n## A worker that can't build\n\nText.";
  const root = new Element("div");
  document.body.append(root);
  const view = docsReader.start(root, {
    title: "Proofkin",
    documents: [
      { path: "README.md", text: readme },
      { path: "docs/get-started.md", text: guide },
      { path: "docs/troubleshooting.md", text: trouble },
    ],
  });
  const doc = root.querySelector("#doc");
  const xref = (target) => {
    const b = doc.querySelectorAll(".doc-xref").find((n) => n.getAttribute("data-path") === target);
    assert.ok(b, `a link to ${target}`);
    return b;
  };
  assert.deepEqual(rendered, [readme], "only the README is drawn at first");
  // A link to a file that isn't one of the documents shows its text and its address.
  assert.ok(doc.textContent.includes("The bridge: bridge/ <bridge/>."));
  assert.deepEqual(doc.querySelectorAll(".doc-xref").map((b) => b.getAttribute("data-path")),
    ["docs/get-started.md", "README.md", "docs/troubleshooting.md"]);

  // The guide's link opens it, drawn then, at its start.
  await fire(xref("docs/get-started.md"), "click");
  assert.deepEqual(rendered, [readme, guide]);
  assert.equal(view.current.path, "docs/get-started.md");
  assert.equal(root.querySelector('.doc-link[aria-current="page"]').getAttribute("data-path"), "docs/get-started.md");
  assert.equal(root.querySelector("#doc-path").textContent, "docs/get-started.md");
  assert.equal(document.activeElement, doc);

  // Its link back opens the README at the heading it names.
  const back = xref("README.md");
  assert.equal(back.getAttribute("data-anchor"), "internet-p2p");
  await fire(back, "click");
  assert.deepEqual(rendered, [readme, guide, readme]);
  assert.equal(view.current.path, "README.md");
  assert.equal(document.activeElement, root.querySelector("#h-internet-p2p"));
  assert.equal(document.activeElement.textContent, "Internet P2P");

  // A link within the document goes to its heading without drawing it again.
  await fire(doc.querySelectorAll(".doc-xref").find((b) => b.getAttribute("data-anchor") === "rotating-and-revoking-keys"), "click");
  assert.equal(rendered.length, 3);
  assert.equal(document.activeElement.textContent, "Rotating and revoking keys");

  // GitHub's anchor drops the heading's punctuation: can't is cant.
  await fire(xref("docs/troubleshooting.md"), "click");
  assert.deepEqual(rendered, [readme, guide, readme, trouble]);
  assert.equal(view.current.path, "docs/troubleshooting.md");
  assert.equal(document.activeElement.localName, "h2");
  assert.equal(document.activeElement.textContent, "A worker that can't build");

  // Nothing leaves the sandbox: the links are buttons in the reader, not addresses to load.
  assert.deepEqual(named(root, "a"), []);
  assert.equal(root.querySelector("iframe"), null);
  console.log("ok: a relative link opens the other document in the reader, at the heading it names");
}

function diagram() {
  const { root } = docsReader.renderDocument("# Architecture\n\n```mermaid\nflowchart LR\n  web --> api\n```");
  const [figure] = named(root, "figure");
  const described = all(figure).filter((n) => n.className === "visually-hidden");
  assert.equal(described.length, 1, "a diagram's description is for a screen reader");
  const css = source("docs-reader.css");
  const rule = (selector) => css.match(new RegExp(`^\\${selector} \\{([^}]*)\\}`, "m"))?.[1] ?? "";
  assert.match(rule(".visually-hidden"), /position: absolute/);
  assert.match(rule(".reader-main"), /overflow: auto;/);
  assert.match(rule(".reader-main"), /position: relative;/, "the pane holds the positioned text it scrolls");
  console.log("ok: the reader's document pane holds its diagrams' descriptions");
}

const sections = { bold, autolink, table, links, diagram };
assert.ok(sections[section], `unknown section ${section}`);
(async () => sections[section]())().catch((err) => {
  console.error(err);
  process.exit(1);
});
