// The page's script (ui/app/*.js) for the web UI's node tests (tests/*.test.cjs).
//
//   const { loadApp, slice, statement } = require("./app-loader.cjs");
//   const sandbox = { document, console };
//   loadApp(sandbox, statement("let draftTree"), slice("// ---------- peers", "function peerNode("));
//   Object.assign(sandbox, { api: fakeApi });
//
// The page runs one classic script, /app.js: the parts in ui/app/, one after another in their
// names' order (src/ui.rs concatenates them), all strict under the "use strict" at the top of the
// first. `app` is that script's text, and `parts` its parts ({ name, file, source }).
//
// loadApp(sandbox, ...code) makes `sandbox` a vm context and runs in it every top-level
// `function` and `async function` declaration of the parts, in strict mode, each at its own line
// of its part (so a stack names the part's file and line), then `code`: the rest of app.js a
// test needs, such as its state (statement(head)) or a section with its wiring (slice(start,
// end)), found in whichever part holds it. Declaring the functions runs none of the page's own
// code, and any function a test runs can call any other app.js declares, in any part, so a test
// never lists the helpers that the code it runs calls. Top-level helpers are therefore
// `function` declarations in app.js, not `const` arrows. Every sandbox also gets the few
// top-level constants those helpers use (`constants` below: dayWords, for stamp()), evaluated
// from app.js's own statements, unless the test's code declares one; a test may still declare
// one later with its own top-level `const`.
//
// A test replaces one of app.js's functions with a fake (an api that records requests) by
// defining it after loadApp: Object.assign(sandbox, { api }), or a script that declares it.
// loadApp refuses a sandbox that already has one, as app.js's own would replace it.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const dir = path.join(__dirname, "..", "ui", "app");
/** The parts of the page's script in their names' order: { name, file, source }. */
const parts = fs.readdirSync(dir).filter((name) => name.endsWith(".js")).sort().map((name) => {
  const file = path.join(dir, name);
  return { name, file, source: fs.readFileSync(file, "utf8") };
});
/** app.js's source, as the page gets it: its parts one after another. */
const app = parts.map((part) => part.source).join("");
const eol = String.fromCharCode(10);

/** app.js's top-level function declarations, across its parts: name → its source, from
 * `function` (or `async function`) at the start of a line to the `}` that ends it at the start
 * of a line. */
const functions = new Map();
/** For each part, a script of only its declarations, each on its own lines, in strict mode as
 * the page's one script is: "use strict" opens its first line, so every line keeps its number. */
const scripts = parts.map(({ name, file, source }) => {
  const lines = source.split(eol);
  const kept = lines.map(() => "");
  for (let i = 0; i < lines.length; i += 1) {
    const head = /^(?:async\s+)?function\*?\s*([\w$]+)\s*\(/.exec(lines[i]);
    if (!head) continue;
    let end = i;
    while (end < lines.length && !/^\}\s*$/.test(lines[end])) end += 1;
    assert.ok(end < lines.length, `${name}'s function ${head[1]} ends with a } at the start of a line`);
    assert.ok(!functions.has(head[1]), `app.js declares function ${head[1]} once (again in ${name})`);
    functions.set(head[1], lines.slice(i, end + 1).join(eol));
    for (let j = i; j <= end; j += 1) kept[j] = lines[j];
    i = end;
  }
  kept[0] = `"use strict";${kept[0]}`;
  return new vm.Script(kept.join(eol), { filename: file });
});

/** The source of app.js from `start` up to (not with) `end`. */
function slice(start, end) {
  const first = app.indexOf(start);
  const last = app.indexOf(end, first + start.length);
  assert.ok(first >= 0 && last > first, `app.js (ui/app/) has ${start} … ${end}`);
  return app.slice(first, last);
}

/** The index of the line that ends the statement starting at `lines[first]`: that line, or the
 * line at the start of a line that ends it (`};`). */
function statementEnd(lines, first, head) {
  let last = first;
  if (!/;\s*$/.test(lines[first])) {
    while (last < lines.length && !/^[\]})].*;\s*$/.test(lines[last])) last += 1;
    assert.ok(last < lines.length, `app.js's statement ${head} ends`);
  }
  return last;
}

/** The top-level statement of app.js that starts a line with `head` ("let draftTree", "const
 * STATUS_TEXT ="): its line, or through the line at the start of a line that ends it (`};`). */
function statement(head) {
  const lines = app.split(eol);
  const first = lines.findIndex((line) => line.startsWith(head));
  assert.ok(first >= 0, `app.js (ui/app/) has a statement ${head}`);
  return lines.slice(first, statementEnd(lines, first, head) + 1).join(eol);
}

/** app.js's top-level constants that every sandbox gets, as helpers any test may run use them:
 * stamp() needs dayWords for a time on the day before or after today (#3358). Each is name → a
 * script, at its statement's line of its part, that evaluates the part's own statement and
 * returns its value. */
const constants = new Map(["dayWords"].map((name) => {
  const head = `const ${name} =`;
  const part = parts.find(({ source }) => source.split(eol).some((line) => line.startsWith(head)));
  assert.ok(part, `app.js (ui/app/) has a statement ${head}`);
  const lines = part.source.split(eol);
  const first = lines.findIndex((line) => line.startsWith(head));
  const text = lines.slice(first, statementEnd(lines, first, head) + 1).join(eol);
  const source = `(() => { "use strict"; ${text}${eol}return ${name}; })()`;
  return [name, new vm.Script(source, { filename: part.file, lineOffset: first })];
}));

/** The source of app.js's top-level function `name`. */
function take(name) {
  assert.ok(functions.has(name), `app.js declares function ${name}`);
  return functions.get(name);
}

/** What a browser always gives the page's script, for a sandbox that doesn't fake it: api()
 * cancels a request with an AbortController past its limit, which a timer sets, and a busy
 * button's idempotency key is random (crypto.getRandomValues). */
const BROWSER = { AbortController, setTimeout, clearTimeout, crypto: require("node:crypto").webcrypto };

/** Runs every top-level function declaration of app.js's parts in `sandbox` (made a vm context),
 * then `code`, the pieces of app.js (or the test's own lines) the test needs; returns the
 * context. */
function loadApp(sandbox, ...code) {
  const early = [...functions.keys()].filter((name) => Object.hasOwn(sandbox, name));
  assert.deepEqual(early, [], `define the fakes of app.js's ${early.join(", ")} after loadApp: its own replace them`);
  for (const [name, value] of Object.entries(BROWSER)) if (!Object.hasOwn(sandbox, name)) sandbox[name] = value;
  const context = vm.isContext(sandbox) ? sandbox : vm.createContext(sandbox);
  for (const script of scripts) script.runInContext(context);
  // A configurable property of the global, which a later top-level `const` of the test's may
  // still declare; none for a test whose own code declares it.
  const own = code.join(eol);
  for (const [name, script] of constants) {
    const declares = new RegExp(`^\\s*(?:const|let|var|class|function)\\s+${name}\\b`, "m");
    if (Object.hasOwn(context, name) || declares.test(own)) continue;
    const value = script.runInContext(context);
    Object.defineProperty(context, name, { value, writable: true, configurable: true });
  }
  if (code.length) vm.runInContext(`"use strict";${eol}${code.join(eol)}`, context, { filename: "app.js" });
  return context;
}

/** A stand-in for app.js's reconcileList (ui/app/14-redraws.js), for a test whose page is plain
 * objects ({ tag, attrs, children }) rather than tests/fake-page.cjs: it draws every item anew
 * with `create`, in order, into `parent` (through its replaceChildren and append, else as its
 * children), and answers them. */
function plainReconcile(parent, items, { create }) {
  const nodes = items.map((item) => create(item));
  if (typeof parent.replaceChildren === "function" && typeof parent.append === "function") {
    parent.replaceChildren();
    parent.append(...nodes);
  } else {
    parent.children = nodes;
  }
  return nodes;
}

module.exports = { app, functions, loadApp, parts, plainReconcile, slice, statement, take };
