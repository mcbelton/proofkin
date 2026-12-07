// The page's script (ui/app.js) for the web UI's node tests (tests/*.test.cjs).
//
//   const { loadApp, slice, statement } = require("./app-loader.cjs");
//   const sandbox = { document, console };
//   loadApp(sandbox, statement("let draftTree"), slice("// ---------- peers", "function peerNode("));
//   Object.assign(sandbox, { api: fakeApi });
//
// loadApp(sandbox, ...code) makes `sandbox` a vm context and runs in it every top-level
// `function` and `async function` declaration of app.js, at its own line of ui/app.js (so a
// stack names the page's line), then `code`: the rest of app.js a test needs, such as its state
// (statement(head)) or a section with its wiring (slice(start, end)). Declaring the functions
// runs none of the page's own code, and any function a test runs can call any other app.js
// declares, so a test never lists the helpers that the code it runs calls. Top-level helpers are
// therefore `function` declarations in app.js, not `const` arrows.
//
// A test replaces one of app.js's functions with a fake (an api that records requests) by
// defining it after loadApp: Object.assign(sandbox, { api }), or a script that declares it.
// loadApp refuses a sandbox that already has one, as app.js's own would replace it.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const file = path.join(__dirname, "..", "ui", "app.js");
/** app.js's source. */
const app = fs.readFileSync(file, "utf8");
const eol = String.fromCharCode(10);

/** app.js's top-level function declarations: name → its source, from `function` (or `async
 * function`) at the start of a line to the `}` that ends it at the start of a line. */
const functions = new Map();
/** app.js with only those declarations (and its "use strict"), each on its own lines. */
let declared;
{
  const lines = app.split(eol);
  const kept = lines.map((line, i) => (i < 5 && /^"use strict";/.test(line) ? line : ""));
  for (let i = 0; i < lines.length; i += 1) {
    const head = /^(?:async\s+)?function\*?\s*([\w$]+)\s*\(/.exec(lines[i]);
    if (!head) continue;
    let end = i;
    while (end < lines.length && !/^\}\s*$/.test(lines[end])) end += 1;
    assert.ok(end < lines.length, `app.js's function ${head[1]} ends with a } at the start of a line`);
    assert.ok(!functions.has(head[1]), `app.js declares function ${head[1]} once`);
    functions.set(head[1], lines.slice(i, end + 1).join(eol));
    for (let j = i; j <= end; j += 1) kept[j] = lines[j];
    i = end;
  }
  declared = kept.join(eol);
}
const script = new vm.Script(declared, { filename: file });

/** The source of app.js from `start` up to (not with) `end`. */
function slice(start, end) {
  const first = app.indexOf(start);
  const last = app.indexOf(end, first + start.length);
  assert.ok(first >= 0 && last > first, `app.js has ${start} … ${end}`);
  return app.slice(first, last);
}

/** The top-level statement of app.js that starts a line with `head` ("let draftTree", "const
 * STATUS_TEXT ="): its line, or through the line at the start of a line that ends it (`};`). */
function statement(head) {
  const lines = app.split(eol);
  const first = lines.findIndex((line) => line.startsWith(head));
  assert.ok(first >= 0, `app.js has a statement ${head}`);
  let last = first;
  if (!/;\s*$/.test(lines[first])) {
    while (last < lines.length && !/^[\]})].*;\s*$/.test(lines[last])) last += 1;
    assert.ok(last < lines.length, `app.js's statement ${head} ends`);
  }
  return lines.slice(first, last + 1).join(eol);
}

/** The source of app.js's top-level function `name`. */
function take(name) {
  assert.ok(functions.has(name), `app.js declares function ${name}`);
  return functions.get(name);
}

/** Runs every top-level function declaration of app.js in `sandbox` (made a vm context), then
 * `code`, the parts of app.js (or the test's own lines) the test needs; returns the context. */
function loadApp(sandbox, ...code) {
  const early = [...functions.keys()].filter((name) => Object.hasOwn(sandbox, name));
  assert.deepEqual(early, [], `define the fakes of app.js's ${early.join(", ")} after loadApp: its own replace them`);
  const context = vm.isContext(sandbox) ? sandbox : vm.createContext(sandbox);
  script.runInContext(context);
  if (code.length) vm.runInContext(`"use strict";${eol}${code.join(eol)}`, context, { filename: "app.js" });
  return context;
}

module.exports = { app, functions, loadApp, slice, statement, take };
