// Cases for New from an idea's accessibility (ui/idea.js, guardDialog in ui/app/10-core.js), run
// by tests/ui.rs (#2551, WCAG 2.2 AA): the dialog is named by its heading and opens on its first
// field; Next with a problem goes to the first field that has one, marked invalid and described by
// the error; the body keeps a focused field clear of the footer; errors and warnings say what they
// are in words, and their colors read at 4.5:1 in both themes; and Escape, the browser's close
// request or a click on the backdrop ask before the dialog goes with what was typed in it.
// The dialog loads from ui/index.html on the small fake page of tests/fake-page.cjs, with
// app.js's own functions (tests/app-loader.cjs) and an API that answers as the agent would.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, $, fire, mount } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

mount(index, "dialog", 'id="idea-new-dialog"', { ready: false });
mount(index, "dialog", 'id="idea-dialog"', { ready: false });
mount(index, "dialog", 'id="confirm-dialog"', { ready: false });
for (const [tag, id] of [["button", "idea-new-btn"], ["span", "ideas-count"], ["ul", "ideas-list"]]) {
  const node = document.createElement(tag);
  node.setAttribute("id", id);
  body.append(node);
}

// ---------- the API ----------
let problems = {};
let preview = null;
async function api(p, options = {}) {
  const at = `${options.method ?? "GET"} ${p}`;
  if (at === "POST /api/ideas/check") return { problems };
  if (at === "POST /api/ideas/preview") return preview();
  if (at === "GET /api/ideas") return { ideas: [] };
  return assert.fail(`unexpected ${at}`);
}
function toast() {}

const app = { name: "app", access: "full", pull_requests: true, checks: ["test"] };
const peers = [{ name: "office", capabilities: ["copilot"], owner: null, new_repo: true, shares: [app] }];
const squads = [{ name: "qa", members: [{ name: "office", online: true }] }];
const sandbox = Object.assign(loadApp({}), { document, Node, HTMLElement: Element, console, setTimeout, clearTimeout });
Object.assign(sandbox, { api, toast, state: { peers, squads } });
vm.runInContext(read("menu.js"), sandbox, { filename: "menu.js" });
vm.runInContext(read("idea.js"), sandbox, { filename: "idea.js" });
// As ui/app/70-live.js does on the page, before initIdeas.
vm.runInContext('guardDialog($("#idea-new-dialog")); guardDialog($("#confirm-dialog")); initIdeas()', sandbox);

// ---------- helpers ----------
const dialog = $("#idea-new-dialog");
const confirm = $("#confirm-dialog");
const submit = () => fire($("#idea-new-form"), "submit");
const settle = () => new Promise((resolve) => setImmediate(resolve));
const describedBy = (id) => $(id).getAttribute("aria-describedby");
/// What a node says: the word for what it is, in its own element, then the text.
function says(id) {
  const word = $(id).querySelector("strong");
  return word ? [word.textContent, $(id).textContent.slice(word.textContent.length)] : [$(id).textContent];
}
/// Answers the ask to close: Close (`close`) or Cancel.
function answer(close) {
  assert.equal(confirm.open, true, "the dialog asks first");
  assert.equal($("#confirm-h").textContent, "Close New from an idea?");
  assert.match($("#confirm-body").textContent, /What you typed stays in it while this tab is open/);
  if (close) confirm.returnValue = "ok";
  confirm.close();
}
/// Sends a request to close the idea's dialog (`how`), answers the ask, if one comes, with
/// `close`, and says whether it asked.
async function closeBy(how, close) {
  const sent = how();
  await settle();
  const asked = confirm.open;
  if (asked) answer(close);
  await sent;
  return asked;
}
const escape = () => fire($("#idea-problem"), "keydown", { key: "Escape" });
const backdrop = () => fire(dialog, "click");
const cancel = () => fire(dialog, "cancel");

/// The custom properties `theme` sets in app.css (":root" for light).
function tokens(selector) {
  const css = read("app.css");
  const at = css.indexOf(`${selector} {`);
  assert.ok(at >= 0, selector);
  const block = css.slice(at, css.indexOf("}", at));
  return Object.fromEntries([...block.matchAll(/(--[\w-]+):\s*(#[0-9a-f]{6})/gi)].map(([, k, v]) => [k, v]));
}
/// WCAG 2.x contrast ratio of two #rrggbb colors.
function contrast(a, b) {
  const lum = (hex) => {
    const [r, g, bl] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
      .map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
  };
  const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}
/// The bodies of app.css's rules for `selector` (one of a rule's selectors), joined.
function rulesFor(selector) {
  const css = read("app.css").replace(/\/\*[\s\S]*?\*\//g, "");
  return [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, sels]) => sels.split(",").map((s) => s.trim()).includes(selector))
    .map(([, , text]) => text.replace(/\s+/g, " ").trim()).join(" ");
}

// The body that scrolls keeps a focused field clear of the footer under it.
assert.match(rulesFor(".idea-new-body"), /scroll-padding-bottom: \d+px/);

// Warnings and errors read at 4.5:1 or more on the dialog in both themes, the dark one chosen or
// the system's.
for (const theme of [":root", ':root[data-theme="dark"]', ":root:not([data-theme])"]) {
  const t = tokens(theme);
  for (const color of ["--warn", "--danger"]) {
    const ratio = contrast(t[color], t["--surface"]);
    assert.ok(ratio >= 4.5, `${color} on --surface in ${theme}: ${ratio.toFixed(2)}`);
  }
}
(async () => {
  // Named by its heading, and opened on its first field.
  assert.equal(dialog.getAttribute("aria-labelledby"), "idea-new-h");
  assert.equal($("#idea-new-h"), null);
  await fire($("#idea-new-btn"), "click");
  assert.equal($("#idea-new-h").textContent, "New from an idea");
  for (const id of ["#idea-peer-note", "#idea-folder-note", "#idea-reviewers-note", "#idea-checks-note"]) {
    assert.ok($(id).className.split(" ").includes("warn-text"), id);
  }
  assert.equal(dialog.open, true);
  assert.equal(document.activeElement, $("#idea-problem"));

  // Nothing typed: Escape, the browser's close request and the backdrop close it without asking.
  for (const how of [escape, cancel, backdrop]) {
    if (!dialog.open) await fire($("#idea-new-btn"), "click");
    assert.equal(await closeBy(how, false), false);
    assert.equal(dialog.open, false);
  }

  // Next with no problem said: the focus goes to it, marked invalid and described by the error,
  // which says it is one in words.
  await fire($("#idea-new-btn"), "click");
  $("#idea-folder").focus();
  await submit();
  assert.equal(document.activeElement, $("#idea-problem"));
  assert.equal($("#idea-problem").getAttribute("aria-invalid"), "true");
  assert.equal(describedBy("#idea-problem"), "idea-problem-hint idea-new-error");
  assert.deepEqual(says("#idea-new-error"), ["Error: ", "Say what problem the idea solves."]);

  // A choice the agent's check says can't work: Next goes to its field, which its own error
  // describes already, and the field before is no longer marked. A check the owner named that the
  // folder lacks is warned about in words too.
  const readOnly = "You may only read app on office: pick a folder you may edit.";
  problems = { folder: readOnly };
  $("#idea-problem").value = "People forget what they want to buy";
  $("#idea-lint").value = "lint";
  await submit();
  assert.equal(document.activeElement, $("#idea-folder"));
  assert.equal($("#idea-folder").getAttribute("aria-invalid"), "true");
  assert.equal(describedBy("#idea-folder"), "idea-folder-hint idea-folder-note idea-folder-error idea-checks-note");
  assert.deepEqual(says("#idea-folder-error"), ["Error: ", readOnly]);
  assert.deepEqual(says("#idea-checks-note"), ["Warning: ", "Folder 'app' has no check lint: pick one of its checks instead (test), or a built-in one."]);
  $("#idea-lint").value = "";
  assert.deepEqual(says("#idea-new-error"), ["Error: ", readOnly]);
  assert.equal($("#idea-problem").getAttribute("aria-invalid"), null);
  assert.equal(describedBy("#idea-problem"), "idea-problem-hint");

  // The check clears as the choice changes; a failure that is about no field marks none.
  problems = {};
  await fire($("#idea-folder"), "change");
  await settle();
  assert.equal($("#idea-folder-error").textContent, "");
  preview = () => { throw new Error("The agent is restarting: try again in a minute."); };
  await submit();
  assert.deepEqual(says("#idea-new-error"), ["Error: ", "The agent is restarting: try again in a minute."]);
  for (const id of ["#idea-problem", "#idea-folder"]) assert.equal($(id).getAttribute("aria-invalid"), null, id);
  assert.equal(describedBy("#idea-folder"), "idea-folder-hint idea-folder-note idea-folder-error idea-checks-note");

  // Something typed: each way out asks first. Cancel keeps the dialog and what was typed, and
  // a second request while it asks doesn't ask again; Close closes it, and the text stays for
  // the next time it opens.
  for (const how of [escape, cancel, backdrop]) {
    const sent = how();
    await settle();
    assert.equal(confirm.open, true, how.name);
    await escape();
    answer(false);
    await sent;
    assert.equal(dialog.open, true, `${how.name}: Cancel keeps it`);
    assert.equal($("#idea-problem").value, "People forget what they want to buy");
  }
  assert.equal(await closeBy(backdrop, true), true);
  assert.equal(dialog.open, false);
  await fire($("#idea-new-btn"), "click");
  assert.equal($("#idea-problem").value, "People forget what they want to buy");
  assert.equal(await closeBy(escape, true), true);
  assert.equal(dialog.open, false);

  // Only Escape, the close request and a backdrop click ask: a click inside closes nothing, and
  // Cancel closes it as it says.
  await fire($("#idea-new-btn"), "click");
  await fire($("#idea-problem"), "click");
  assert.equal(dialog.open, true);
  await fire($("#idea-new-cancel"), "click");
  assert.equal(confirm.open, false);
  assert.equal(dialog.open, false);

  console.log("ok: New from an idea is named by its heading and opens on its first field, Next goes to the first field with a problem described by its error, errors and warnings say what they are in words at 4.5:1, and Escape or a backdrop click asks before it goes with what was typed");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
