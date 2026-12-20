// The README stays a short front page and the docs' links lead somewhere (#3205), run by
// tests/ui.rs with `node --test`:
// - README.md is at most 50 KiB, so GitHub's repository page, which cuts a README at 500 KiB,
//   shows all of it with room to spare;
// - every relative link and #anchor in README.md and docs/**/*.md resolves: a linked file or
//   folder is tracked by git with its exact case, and an anchor is a heading's, worked out the
//   way GitHub does it (lowercase, punctuation dropped, spaces to hyphens, -1, -2 for repeated
//   headings), or an explicit <a id> or <a name>;
// - the app's links into the docs (src/repo_fit.rs, src/ui/connect.rs) resolve the same way,
//   both https://github.com/mcbelton/proofkin#… and …/blob/main/<path>#….
// Fenced code blocks, HTML comments and code spans, including code spans that wrap lines, are
// skipped. Each failure names the file, the line and the link.
"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

const ROOT = path.join(__dirname, "..");
const README_LIMIT = 50 * 1024;
const REPO_URL = "https://github.com/mcbelton/proofkin";
const APP_FILES = ["src/repo_fit.rs", "src/ui/connect.rs"];

function blank(text) {
  return text.replace(/[^\n]/g, " ");
}

// Blanks fenced code blocks, line by line, so offsets and line numbers stay the same.
function maskFences(lines) {
  const out = lines.slice();
  let fence = null;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (fence) {
      const close = /^\s*(`{3,}|~{3,})\s*$/.exec(line);
      if (close && close[1][0] === fence[0] && close[1].length >= fence.length) fence = null;
      out[i] = blank(line);
      continue;
    }
    const open = /^\s*(`{3,}|~{3,})(.*)$/.exec(line);
    if (open && !(open[1][0] === "`" && open[2].includes("`"))) {
      fence = open[1];
      out[i] = blank(line);
    }
  }
  return out;
}

function maskComments(text) {
  return text.replace(/<!--[\s\S]*?-->/g, blank);
}

// Blanks the code spans of one block of text: a run of backticks up to the next run of the
// same length, across lines; a run with no match stays as it is.
function maskSpansIn(text) {
  let out = "";
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (c === "\\") {
      out += text.slice(i, i + 2);
      i += 2;
      continue;
    }
    if (c !== "`") {
      out += c;
      i++;
      continue;
    }
    let j = i;
    while (text[j] === "`") j++;
    const run = j - i;
    let close = -1;
    for (let k = j; k < text.length; ) {
      if (text[k] !== "`") {
        k++;
        continue;
      }
      let e = k;
      while (text[e] === "`") e++;
      if (e - k === run) {
        close = k;
        break;
      }
      k = e;
    }
    if (close < 0) {
      out += text.slice(i, j);
      i = j;
      continue;
    }
    out += blank(text.slice(i, close + run));
    i = close + run;
  }
  return out;
}

// A code span can't cross a blank line, a heading, a list item's start or a table row.
const BLOCK_START = /^\s*$|^ {0,3}#{1,6}(\s|$)|^\s*([-*+]|\d{1,9}[.)])(\s|$)|^\s*\|/;

function maskCodeSpans(lines) {
  const out = [];
  let block = [];
  const flush = () => {
    if (block.length) out.push(...maskSpansIn(block.join("\n")).split("\n"));
    block = [];
  };
  for (const line of lines) {
    if (BLOCK_START.test(line)) flush();
    block.push(line);
  }
  flush();
  return out;
}

const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " " };

// A heading's Markdown as GitHub shows it: code spans keep their text, links and images their
// text, HTML tags and emphasis go, escapes and entities are their characters.
function headingText(raw) {
  const kept = [];
  const keep = (text) => `\u0000${kept.push(text) - 1}\u0000`;
  let s = "";
  for (let i = 0; i < raw.length; ) {
    if (raw[i] === "\\" && /[!-/:-@[-`{-~]/.test(raw[i + 1] || "")) {
      s += keep(raw[i + 1]);
      i += 2;
      continue;
    }
    if (raw[i] !== "`") {
      s += raw[i++];
      continue;
    }
    let j = i;
    while (raw[j] === "`") j++;
    const run = raw.slice(i, j);
    const close = raw.indexOf(run, j);
    if (close < 0 || raw[close + run.length] === "`") {
      s += run;
      i = j;
      continue;
    }
    let code = raw.slice(j, close).replace(/\n/g, " ");
    if (code.length > 2 && code.startsWith(" ") && code.endsWith(" ") && code.trim()) {
      code = code.slice(1, -1);
    }
    s += keep(code);
    i = close + run.length;
  }
  s = s
    .replace(/<(https?:\/\/[^>\s]+)>/g, "$1")
    .replace(/<\/?[A-Za-z][^>]*>/g, "")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]*)\]\[[^\]]*\]/g, "$1")
    .replace(/(^|[^\p{L}\p{N}_])_+(?=\S)/gu, "$1")
    .replace(/(?<=\S)_+(?![\p{L}\p{N}_])/gu, "")
    .replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (all, name) => {
      if (name[0] !== "#") return ENTITIES[name.toLowerCase()] ?? all;
      const hex = name[1] === "x" || name[1] === "X";
      return String.fromCodePoint(parseInt(name.slice(hex ? 2 : 1), hex ? 16 : 10));
    });
  return s.replace(/\u0000(\d+)\u0000/g, (all, n) => kept[Number(n)]).trim();
}

// GitHub's anchor for a heading's text (github-slugger): lowercase, everything but letters,
// marks, numbers, connector punctuation, spaces and hyphens dropped, each space a hyphen.
function slug(text) {
  return text
    .toLowerCase()
    .replace(/[^\p{L}\p{M}\p{N}\p{Pc}\- ]/gu, "")
    .replace(/ /g, "-");
}

// Gives a repeated heading's anchor -1, -2, … as GitHub does.
function slugger() {
  const seen = new Map();
  return (text) => {
    const base = slug(text);
    let result = base;
    while (seen.has(result)) {
      seen.set(base, seen.get(base) + 1);
      result = `${base}-${seen.get(base)}`;
    }
    seen.set(result, 0);
    return result;
  };
}

const ATX = /^ {0,3}(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?[ \t]*$/;
const NOT_PARAGRAPH = /^\s*([-*+>|<]|\d{1,9}[.)](\s|$))|^ {4}/;

function headings(lines) {
  const out = [];
  for (let i = 0; i < lines.length; i++) {
    const atx = ATX.exec(lines[i]);
    if (atx) {
      out.push({ text: atx[2] || "", line: i + 1 });
      continue;
    }
    if (!/^ {0,3}(=+|-{2,})[ \t]*$/.test(lines[i])) continue;
    let start = i;
    while (start > 0 && lines[start - 1].trim() && !ATX.test(lines[start - 1])) start--;
    const para = lines.slice(start, i);
    if (para.length && !para.some((line) => NOT_PARAGRAPH.test(line))) {
      out.push({ text: para.map((line) => line.trim()).join(" "), line: start + 1 });
    }
  }
  return out;
}

function lineOf(starts, offset) {
  let lo = 0;
  let hi = starts.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (starts[mid] <= offset) lo = mid;
    else hi = mid - 1;
  }
  return lo + 1;
}

function lineStarts(text) {
  const starts = [0];
  for (let i = 0; i < text.length; i++) if (text[i] === "\n") starts.push(i + 1);
  return starts;
}

// An inline link's destination, from just after its "](": <…>, or up to a space or the ")"
// that closes it.
function destination(text, at) {
  let i = at;
  while (text[i] === " " || text[i] === "\t") i++;
  if (text[i] === "<") {
    const end = text.indexOf(">", i);
    return end < 0 ? null : { dest: text.slice(i + 1, end), at: i };
  }
  let depth = 0;
  let j = i;
  for (; j < text.length; j++) {
    const c = text[j];
    if (c === "\\") {
      j++;
      continue;
    }
    if (/\s/.test(c)) break;
    if (c === "(") depth++;
    if (c === ")") {
      if (depth === 0) break;
      depth--;
    }
  }
  return { dest: text.slice(i, j), at: i };
}

// Reads a Markdown file: its anchors and its links, each with its line.
function parseMarkdown(source) {
  const text = source.replace(/\r\n?/g, "\n");
  const outside = maskComments(maskFences(text.split("\n")).join("\n")).split("\n");
  const prose = maskCodeSpans(outside).join("\n");
  const anchors = new Set();
  const next = slugger();
  for (const heading of headings(outside)) anchors.add(next(headingText(heading.text)));
  for (const m of prose.matchAll(/<a\s[^>]*?\b(?:id|name)\s*=\s*(?:"([^"]*)"|'([^']*)')/gi)) {
    anchors.add(m[1] ?? m[2]);
  }
  const starts = lineStarts(prose);
  const links = [];
  for (const m of prose.matchAll(/^ {0,3}\[[^\]\n]+\]:[ \t]*(<[^>\n]*>|\S+)/gm)) {
    const at = m.index + m[0].length - m[1].length;
    links.push({ dest: m[1].replace(/^<(.*)>$/, "$1"), line: lineOf(starts, at) });
  }
  for (let i = prose.indexOf("]("); i >= 0; i = prose.indexOf("](", i + 2)) {
    if (prose[i - 1] === "\\") continue;
    const found = destination(prose, i + 2);
    if (found) links.push({ dest: found.dest, line: lineOf(starts, found.at) });
  }
  const html = /<(?:a|img|source)\b[^>]*?\s(?:href|src)\s*=\s*(?:"([^"]*)"|'([^']*)')/gi;
  for (const m of prose.matchAll(html)) {
    links.push({ dest: m[1] ?? m[2], line: lineOf(starts, m.index) });
  }
  links.sort((a, b) => a.line - b.line);
  return { anchors, links };
}

// A repository to check: its tracked files and a way to read them.
function gitRepo(root) {
  const files = execFileSync("git", ["ls-files", "-z"], { cwd: root, encoding: "utf8" })
    .split("\0")
    .filter(Boolean);
  return memoryRepo(files, (file) => fs.readFileSync(path.join(root, file), "utf8"));
}

function memoryRepo(files, read) {
  const dirs = new Set([""]);
  for (const file of files) {
    for (let i = file.indexOf("/"); i >= 0; i = file.indexOf("/", i + 1)) {
      dirs.add(file.slice(0, i));
    }
  }
  const parsed = new Map();
  return {
    files: new Set(files),
    dirs,
    read,
    markdown(file) {
      if (!parsed.has(file)) parsed.set(file, parseMarkdown(read(file)));
      return parsed.get(file);
    },
  };
}

const LINE_ANCHOR = /^L\d+(C\d+)?(-L\d+(C\d+)?)?$/;

// Why a link from a file doesn't resolve, or null when it does (or isn't to this repository).
function checkLink(repo, from, raw) {
  const dest = raw.trim();
  if (!dest || /^[a-z][a-z0-9+.-]*:/i.test(dest) || dest.startsWith("//")) return null;
  const hash = dest.indexOf("#");
  let target = hash < 0 ? dest : dest.slice(0, hash);
  const anchor = hash < 0 ? "" : dest.slice(hash + 1);
  let query = "";
  const q = target.indexOf("?");
  if (q >= 0) {
    query = target.slice(q + 1);
    target = target.slice(0, q);
  }
  let file = from;
  if (target) {
    let decoded;
    try {
      decoded = decodeURIComponent(target);
    } catch {
      return `${target} isn't a valid address`;
    }
    const joined = decoded.startsWith("/")
      ? decoded.slice(1)
      : path.posix.join(path.posix.dirname(from), decoded);
    const norm = path.posix.normalize(joined || ".").replace(/\/+$/, "");
    if (norm === ".." || norm.startsWith("../")) return `${decoded} is outside the repository`;
    const name = norm === "." ? "" : norm;
    if (repo.dirs.has(name)) {
      return anchor ? `#${anchor} names a heading, but ${name || "/"} is a folder` : null;
    }
    if (!repo.files.has(name)) {
      return `${name} isn't a file or folder git tracks (with this case)`;
    }
    file = name;
  }
  if (!anchor) return null;
  let id;
  try {
    id = decodeURIComponent(anchor);
  } catch {
    return `#${anchor} isn't a valid anchor`;
  }
  const markdown = /\.(md|markdown)$/i.test(file);
  if (LINE_ANCHOR.test(id) && (!markdown || /(^|&)plain=1(&|$)/.test(query))) return null;
  if (!markdown) return `#${id} isn't a line of ${file}`;
  id = id.replace(/^user-content-/, "");
  if (repo.markdown(file).anchors.has(id)) return null;
  return `${file} has no heading or anchor #${id}`;
}

function docFiles(repo) {
  return [...repo.files].filter(
    (file) => file === "README.md" || (file.startsWith("docs/") && /\.md$/i.test(file)),
  );
}

// The broken links of README.md and docs/**/*.md, each "file:line: link: why".
function brokenDocLinks(repo) {
  const out = [];
  for (const file of docFiles(repo).sort()) {
    for (const link of repo.markdown(file).links) {
      const why = checkLink(repo, file, link.dest);
      if (why) out.push(`${file}:${link.line}: ${link.dest}: ${why}`);
    }
  }
  return out;
}

// The links to this repository on GitHub that a Rust file's code (not its tests) builds, with
// its `const NAME: &str` prefixes filled in as format! does.
function appLinks(source) {
  const text = source.replace(/\r\n?/g, "\n");
  const code = text.split(/^\s*#\[cfg\(test\)\]/m)[0];
  const consts = new Map();
  const constDef = /const\s+([A-Z_][A-Z0-9_]*)\s*:\s*&(?:'static\s+)?str\s*=\s*"([^"\\]*)"/g;
  for (const m of code.matchAll(constDef)) consts.set(m[1], m[2]);
  const starts = lineStarts(code);
  const out = [];
  for (const m of code.matchAll(/"((?:[^"\\\n]|\\.)*)"/g)) {
    const before = code.slice(code.lastIndexOf("\n", m.index) + 1, m.index);
    if (/const\s+\w+\s*:\s*&(?:'static\s+)?str\s*=\s*$/.test(before)) continue;
    const value = m[1].replace(/\{([A-Z_][A-Z0-9_]*)\}/g, (all, name) =>
      consts.has(name) ? consts.get(name) : all,
    );
    for (const url of value.matchAll(/https:\/\/github\.com\/mcbelton\/proofkin(?![\w.-])[^\s"'<>(){}[\]]*/g)) {
      out.push({ url: url[0], line: lineOf(starts, m.index) });
    }
  }
  return out;
}

// A GitHub address of this repository as a link from its top, or null when it isn't one to
// its files (an issue, a release).
function repoPath(url) {
  const rest = url.slice(REPO_URL.length);
  if (rest === "" || rest === "/") return null;
  const readme = /^\/?#(.*)$/.exec(rest);
  if (readme) return `/README.md#${readme[1]}`;
  const file = /^\/(?:blob|tree)\/[^/#?]+(\/[^#]*)?(#.*)?$/.exec(rest);
  if (file) return `${file[1] || "/"}${file[2] || ""}`;
  return null;
}

function brokenAppLinks(repo, files) {
  const out = [];
  for (const file of files) {
    for (const link of appLinks(repo.read(file))) {
      const dest = repoPath(link.url);
      const why = dest && checkLink(repo, "README.md", dest);
      if (why) out.push(`${file}:${link.line}: ${link.url}: ${why}`);
    }
  }
  return out;
}

// README.md's size as GitHub stores it, with LF line endings.
function readmeBytes(root) {
  const bytes = fs.readFileSync(path.join(root, "README.md"));
  let crlf = 0;
  for (let i = 1; i < bytes.length; i++) if (bytes[i] === 10 && bytes[i - 1] === 13) crlf++;
  return bytes.length - crlf;
}

function anchorsOf(markdown) {
  return [...parseMarkdown(markdown).anchors];
}

test("a heading's anchor is its text in lowercase, punctuation dropped and spaces to hyphens", () => {
  assert.equal(slug("Evidence-driven development with agents"), "evidence-driven-development-with-agents");
  assert.equal(slug("Connect other agents (MCP and A2A)"), "connect-other-agents-mcp-and-a2a");
  assert.equal(slug("When the failed job's run is still going"), "when-the-failed-jobs-run-is-still-going");
  assert.equal(slug("Install (no source code or Rust needed)"), "install-no-source-code-or-rust-needed");
  assert.equal(slug("Q&A: what? / why!"), "qa-what--why");
  assert.equal(slug("snake_case stays, ünïcödé too"), "snake_case-stays-ünïcödé-too");
  assert.deepEqual(
    anchorsOf(
      [
        "# The `proofkin pr` command",
        "## [Web UI](docs/web-ui.md) &amp; more ##",
        "### __Bold__ and *stars* and `a_b_`",
        "Setext heading",
        "==============",
      ].join("\n"),
    ),
    [
      "the-proofkin-pr-command",
      "web-ui--more",
      "bold-and-stars-and-a_b_",
      "setext-heading",
    ],
  );
});

test("a repeated heading's anchor gets -1, -2 in order, past an anchor already taken", () => {
  assert.deepEqual(
    anchorsOf(["## Options", "## Options", "### Options", "## Options-1", "## Options"].join("\n")),
    ["options", "options-1", "options-2", "options-1-1", "options-3"],
  );
});

test("explicit <a id> and <a name> anchors count; fenced blocks and comments hide headings", () => {
  const markdown = [
    '<a id="limits-per-agent"></a>**Limits per agent.** Text.',
    "<a name='old-name'></a>",
    "```markdown",
    "## Not a heading",
    "```",
    "<!-- ## Nor this",
    "-->",
    "## Real",
  ].join("\n");
  assert.deepEqual(anchorsOf(markdown).sort(), ["limits-per-agent", "old-name", "real"]);
});

test("code spans hide their links, including a code span that wraps a line", () => {
  const markdown = [
    "Before `[one](missing-one.md) and a code span",
    "that wraps [two](missing-two.md)` and a [real](#gone) link.",
    "",
    "A span ``with ` inside [three](missing-three.md)`` ends; a ` alone [four](#four).",
    "",
    "Not across paragraphs: `[five](#five)",
    "",
    "[six](#six) `then`",
    "  ```",
    "  [seven](missing-seven.md)",
    "  ```",
    "[ref]: missing-ref.md",
    '<a href="#eight">eight</a> `<a href="#nine">`',
  ].join("\n");
  const links = parseMarkdown(markdown).links.map((link) => `${link.line}:${link.dest}`);
  assert.deepEqual(links, ["2:#gone", "4:#four", "6:#five", "8:#six", "12:missing-ref.md", "13:#eight"]);
});

test("each broken link is named with its file, line and why; good ones pass", () => {
  const files = {
    "README.md": [
      "# Proofkin",
      "See [the guide](docs/guide.md#start-here), [a folder](docs/), [code](src/x.rs#L3-L9).",
      "Broken: [case](Docs/guide.md), [anchor](docs/guide.md#nowhere), [here](#gone).",
      "Out: [up](../other.md), [web](https://example.com/#x), [mail](mailto:a@b.c).",
    ].join("\n"),
    "docs/guide.md": "# Guide\n\n## Start here\n\nBack [home](../README.md#proofkin).\n",
    "src/x.rs": "fn main() {}\n",
  };
  const repo = memoryRepo(Object.keys(files), (file) => files[file]);
  assert.deepEqual(brokenDocLinks(repo), [
    "README.md:3: Docs/guide.md: Docs/guide.md isn't a file or folder git tracks (with this case)",
    "README.md:3: docs/guide.md#nowhere: docs/guide.md has no heading or anchor #nowhere",
    "README.md:3: #gone: README.md has no heading or anchor #gone",
    "README.md:4: ../other.md: ../other.md is outside the repository",
  ]);
  const app = [
    'const DOCS: &str = "https://github.com/mcbelton/proofkin/blob/main/";',
    'const README: &str = "https://github.com/mcbelton/proofkin#";',
    'fn a() { format!("{DOCS}docs/guide.md#start-here"); format!("{README}proofkin"); }',
    'fn b() { format!("{README}gone"); json!({"url": "https://github.com/mcbelton/proofkin/blob/main/docs/guide.md#nope"}); }',
    'fn c() { "https://github.com/mcbelton/proofkin/issues/1"; }',
    "#[cfg(test)]",
    'mod tests { const T: &str = "https://github.com/mcbelton/proofkin#test-only"; }',
  ].join("\n");
  const withApp = memoryRepo([...Object.keys(files), "src/app.rs"], (file) =>
    file === "src/app.rs" ? app : files[file],
  );
  assert.deepEqual(brokenAppLinks(withApp, ["src/app.rs"]), [
    "src/app.rs:4: https://github.com/mcbelton/proofkin#gone: README.md has no heading or anchor #gone",
    "src/app.rs:4: https://github.com/mcbelton/proofkin/blob/main/docs/guide.md#nope: docs/guide.md has no heading or anchor #nope",
  ]);
});

test("README.md stays under 50 KiB, so GitHub's repository page shows all of it", () => {
  const bytes = readmeBytes(ROOT);
  assert.ok(
    bytes <= README_LIMIT,
    `README.md is ${bytes} bytes, over ${README_LIMIT} (50 KiB): move its detail to its area's page in docs/`,
  );
});

test("every relative link and #anchor in README.md and docs/ resolves", () => {
  const broken = brokenDocLinks(gitRepo(ROOT));
  assert.deepEqual(broken, [], `broken links:\n${broken.join("\n")}`);
});

test("the app's links into the docs resolve", () => {
  const repo = gitRepo(ROOT);
  const broken = brokenAppLinks(repo, APP_FILES);
  assert.deepEqual(broken, [], `broken links:\n${broken.join("\n")}`);
  const found = APP_FILES.flatMap((file) => appLinks(repo.read(file)));
  assert.ok(
    found.some((link) => /#./.test(link.url)),
    "the app's files must still link into the docs at an anchor",
  );
});
