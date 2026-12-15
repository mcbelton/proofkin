// Cases for the page's shared helpers of #2670 and #2672 (ui/app/10-core.js), run by tests/ui.rs:
// a busy button, an incomplete form's primary action, a recoverable action's timed inline Undo,
// and the confirm dialog's name typed to confirm. They run on the small fake page of
// tests/fake-page.cjs, with ui/index.html's own markup where the helpers use it, and timers the
// cases run themselves.
//
//   node tests/busy_forms_undo.test.cjs <busy|form|undo|typed>
//
// busy:  a busy button is aria-disabled, never disabled, says what it does ("Saving…") and keeps
//   its focus; another click, Enter or Space does nothing; it is as it was once its request ends,
//   well or not, and keeps its idempotency key for a retry after a failure, a new one after a
//   success.
// form:  an incomplete form's primary action stays enabled; pressed, it lands on the error
//   summary, which links each field, or on the first field in error; each field says its problem
//   under it, naming its label, and is aria-invalid; a field that passes as the owner types is
//   cleared at once. An option that doesn't apply is aria-disabled, with its reason shown, and
//   ignores clicks.
// undo:  a recoverable action's Undo shows on the row or card it changed, not in a toast, and is
//   said once in a polite status; Undo calls the restore path, busy meanwhile, and goes once it is
//   done; a refusal shows by it in the server's words; once the window ends the Undo goes and the
//   action is final; an offer for the same object replaces the last, and a host drawn again puts
//   it back.
// typed: the confirm dialog, an alertdialog, asks for the name typed to confirm a rare
//   irreversible action: the focus starts in its field, another name is refused under it with
//   the dialog kept open, typing clears that and isn't a change to discard, Escape cancels at
//   once and the right name confirms; a confirm without one hides the field.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { Element, Node, document, body, $, fire, newEvent, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");

// Timers run when a case says: an Undo whose window ends.
const timers = [];
const sandbox = {
  document, Node, HTMLElement: Element, console, crypto: require("node:crypto").webcrypto,
  setTimeout: (fn, ms) => {
    const timer = { fn, ms, cleared: false };
    timers.push(timer);
    return timer;
  },
  clearTimeout: (timer) => {
    if (timer) timer.cleared = true;
  },
};
loadApp(sandbox, statement("const undoOffers"));
const { el } = sandbox;

/** A promise and the functions that settle it. */
function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

/** Dispatches `type` on `node` (with `attrs`), without waiting for its handlers. */
function dispatch(node, type, attrs = {}) {
  const event = Object.assign(newEvent(type), attrs);
  node.dispatchEvent(event);
  return event;
}

async function busy() {
  const button = el("button", { type: "button", class: "btn primary", "data-icon": "approve" },
    "Approve ", el("span", { class: "badge" }, "2"));
  body.append(button);
  const asked = [];
  let running = null;
  button.addEventListener("click", () => {
    running = sandbox.busyButton(button, "Approving…", (key) => {
      const answer = deferred();
      asked.push({ key, answer });
      return answer.promise;
    });
  });
  button.focus();

  button.click();
  assert.equal(asked.length, 1);
  assert.equal(button.getAttribute("aria-disabled"), "true");
  assert.equal(button.disabled, false, "aria-disabled, never disabled");
  assert.equal(button.textContent, "Approving…");
  assert.equal(document.activeElement, button, "the focus stays on it");
  assert.ok(sandbox.buttonBusy(button));
  const first = running;
  // Another click, Enter or Space does nothing while it runs; another key goes on.
  assert.equal(button.click(), false, "a click is held back");
  assert.ok(dispatch(button, "keydown", { key: "Enter" }).defaultPrevented);
  assert.ok(dispatch(button, "keydown", { key: " " }).defaultPrevented);
  assert.ok(!dispatch(button, "keydown", { key: "Tab" }).defaultPrevented);
  assert.equal(await sandbox.busyButton(button, "Approving…", () => assert.fail("ran twice")), undefined);
  assert.equal(asked.length, 1, "asked once");

  // A failure restores it, and its retry carries the same key.
  asked[0].answer.reject(new Error("The agent can't be reached"));
  await assert.rejects(first, /can't be reached/);
  assert.equal(button.hasAttribute("aria-disabled"), false);
  assert.equal(button.textContent, "Approve 2");
  assert.equal(button.querySelector(".badge")?.textContent, "2", "its own words and badge");
  assert.equal(document.activeElement, button);
  assert.ok(!sandbox.buttonBusy(button));
  button.click();
  assert.equal(asked.length, 2);
  assert.match(asked[0].key, /^[0-9a-f]{32}$/);
  assert.equal(asked[1].key, asked[0].key, "a retry can't act twice");

  // A success restores it too, and the next request gets a new key.
  asked[1].answer.resolve({ approved: true });
  assert.deepEqual(await running, { approved: true });
  assert.equal(button.hasAttribute("aria-disabled"), false);
  assert.equal(button.textContent, "Approve 2");
  assert.equal(document.activeElement, button);
  button.click();
  assert.notEqual(asked[2].key, asked[0].key);
  asked[2].answer.resolve(null);
  await running;

  // A button that was aria-disabled before, for a reason of its own, stays so.
  const held = el("button", { type: "button", class: "btn", "aria-disabled": "false" }, "Merge");
  body.append(held);
  await sandbox.busyButton(held, "Merging…", async () => {
    assert.equal(held.getAttribute("aria-disabled"), "true");
  });
  assert.equal(held.getAttribute("aria-disabled"), "false");
  assert.equal(held.textContent, "Merge");
}

async function form() {
  const summary = el("div", { class: "error-summary", hidden: true });
  const repo = el("input", { id: "f-repo", "aria-describedby": "f-repo-hint" });
  const name = el("input", { id: "f-name" });
  const start = el("button", { type: "submit", class: "btn primary", id: "f-start" }, "Start plan");
  const f = el("form", { id: "f" },
    summary,
    el("div", { class: "field" },
      el("label", { for: "f-repo" }, "Repository"), repo,
      el("p", { class: "muted small", id: "f-repo-hint" }, "Where the plan runs")),
    el("div", { class: "field" }, el("label", {}, "Name ", name)),
    start);
  body.append(f);
  const problems = () => [
    !repo.value && { field: "f-repo", text: "choose where this runs" },
    !name.value && { field: name, text: "give the plan a name" },
  ].filter(Boolean);
  start.focus();

  assert.equal(sandbox.formReady(f, problems), false);
  assert.equal(start.disabled, false, "the primary action stays enabled");
  assert.equal(start.hasAttribute("aria-disabled"), false);
  assert.equal(document.activeElement, summary, "it lands on the summary");
  assert.equal(summary.hidden, false);
  assert.equal(summary.getAttribute("tabindex"), "-1");
  assert.equal(summary.querySelector(".error-summary-title").textContent, "There is a problem");
  const links = summary.querySelectorAll("a");
  assert.deepEqual(links.map((a) => [a.getAttribute("href"), a.textContent]), [
    ["#f-repo", "Repository: choose where this runs"],
    ["#f-name", "Name: give the plan a name"],
  ]);
  assert.equal($("#f-repo-problem").textContent, "Repository: choose where this runs");
  assert.equal(repo.nextElementSibling, $("#f-repo-problem"), "under its field");
  assert.equal($("#f-repo-problem").hasAttribute("role"), false, "not live");
  assert.equal(repo.getAttribute("aria-invalid"), "true");
  assert.equal(repo.getAttribute("aria-describedby"), "f-repo-hint f-repo-problem");
  assert.equal(name.getAttribute("aria-describedby"), "f-name-problem");
  const clicked = await fire(links[1], "click");
  assert.ok(clicked.defaultPrevented);
  assert.equal(document.activeElement, name, "a summary link goes to its field");

  // Each problem goes the moment its field passes.
  repo.value = "acme/app";
  await fire(repo, "input");
  assert.equal($("#f-repo-problem"), null);
  assert.equal(repo.hasAttribute("aria-invalid"), false);
  assert.equal(repo.getAttribute("aria-describedby"), "f-repo-hint");
  assert.deepEqual(summary.querySelectorAll("a").map((a) => a.textContent), ["Name: give the plan a name"]);
  // A field emptied again isn't flagged before the action is pressed again.
  repo.value = "";
  await fire(repo, "input");
  assert.equal($("#f-repo-problem"), null);
  repo.value = "acme/app";
  name.value = "Fix login";
  await fire(name, "change");
  assert.equal(name.hasAttribute("aria-invalid"), false);
  assert.equal(name.hasAttribute("aria-describedby"), false);
  assert.equal(summary.hidden, true);
  assert.equal(sandbox.formReady(f, problems), true);

  // Without a summary, it lands on the first field in error.
  summary.remove();
  name.value = "";
  start.focus();
  assert.equal(sandbox.formReady(f, problems), false);
  assert.equal(document.activeElement, name);

  // An option that doesn't apply: aria-disabled, its reason under it, clicks held back.
  const merge = el("button", { type: "button", class: "btn", id: "f-merge" }, "Merge now");
  f.append(merge);
  let merged = 0;
  merge.addEventListener("click", () => {
    merged += 1;
  });
  sandbox.notApplicable(merge, "Merges are held for acme/app.");
  assert.equal(merge.getAttribute("aria-disabled"), "true");
  assert.equal(merge.disabled, false);
  assert.equal($("#f-merge-why").textContent, "Merges are held for acme/app.");
  assert.equal(merge.getAttribute("aria-describedby"), "f-merge-why");
  merge.click();
  assert.ok(dispatch(merge, "keydown", { key: "Enter" }).defaultPrevented);
  assert.equal(merged, 0);
  sandbox.notApplicable(merge, null);
  assert.equal(merge.hasAttribute("aria-disabled"), false);
  assert.equal(merge.hasAttribute("aria-describedby"), false);
  assert.equal($("#f-merge-why"), null);
  merge.click();
  assert.equal(merged, 1);
}

async function undo() {
  mount(index, "p", 'class="visually-hidden" id="undo-status"');
  const status = $("#undo-status");
  assert.equal(status.getAttribute("role"), "status", "a polite status");
  const heading = el("h2", { tabindex: "-1" }, "Handlers");
  const list = el("ul", { id: "handlers" }, el("li", {}, "deploy"));
  body.append(heading, list);
  assert.equal(sandbox.undoWindowWords(600_000), "for 10 minutes");
  assert.equal(sandbox.undoWindowWords(60_000), "for 1 minute");
  assert.equal(sandbox.undoWindowWords(30_000), "for 30 seconds");

  const restores = [];
  const done = [];
  let gone = 0;
  const offer = (what = "Handler review removed") => sandbox.offerUndo({
    key: "handler:review", host: list, what, ms: 600_000,
    restore: () => {
      const answer = deferred();
      restores.push(answer);
      return answer.promise;
    },
    undone: (result) => done.push(result),
    gone: () => {
      gone += 1;
    },
    focusAfter: () => heading,
  });

  let made = offer();
  const said = "Handler review removed: Undo brings it back for 10 minutes.";
  assert.equal(made.node.parentNode, list, "on the list it changed, not in a toast");
  assert.equal(made.node.querySelector("span").textContent, said);
  assert.equal(status.textContent, said, "said once, politely");
  assert.equal(timers.at(-1).ms, 600_000);
  const button = made.node.querySelector("button");
  assert.equal(button.textContent, "Undo");
  assert.equal(button.getAttribute("aria-describedby"), made.node.querySelector("span").id);
  assert.equal(sandbox.undoOffered("handler:review"), made.node);

  // A host drawn again puts it back.
  list.replaceChildren(el("li", {}, "deploy"));
  list.append(sandbox.undoOffered("handler:review"));
  assert.equal(list.querySelector(".undo-inline"), made.node);

  // Undo calls the restore path, busy meanwhile; refused, it says why and stays.
  button.focus();
  let clicked = dispatch(button, "click");
  assert.equal(restores.length, 1);
  assert.equal(button.textContent, "Undoing…");
  assert.equal(button.getAttribute("aria-disabled"), "true");
  button.click();
  assert.equal(restores.length, 1, "asked once");
  restores[0].reject(Object.assign(new Error("the kind 'review' has a handler again, added since: remove it first"), { status: 400 }));
  await Promise.all(clicked.pending);
  assert.equal(made.node.querySelector(".form-error").textContent, "the kind 'review' has a handler again, added since: remove it first");
  assert.equal(made.node.querySelector(".form-error").getAttribute("role"), "alert");
  assert.equal(list.querySelector(".undo-inline"), made.node, "the Undo stays");
  assert.equal(button.textContent, "Undo");
  assert.equal(button.hasAttribute("aria-disabled"), false);
  assert.equal(document.activeElement, button);

  // Done, the Undo goes, the focus moves on, and it is said.
  clicked = dispatch(button, "click");
  assert.equal(made.node.querySelector(".form-error").textContent, "", "the old error goes");
  restores[1].resolve({ handler: { kind: "review" } });
  await Promise.all(clicked.pending);
  assert.equal(list.querySelector(".undo-inline"), null);
  assert.equal(sandbox.undoOffered("handler:review"), null);
  assert.deepEqual(done, [{ handler: { kind: "review" } }]);
  assert.equal(status.textContent, "Handler review removed: undone.");
  assert.equal(document.activeElement, heading);
  assert.equal(timers.at(-1).cleared, true);
  assert.equal(gone, 0);

  // An offer for the same object replaces the last one.
  const old = offer();
  const oldTimer = timers.at(-1);
  made = offer("Handler review removed again");
  assert.equal(old.node.parentNode, null);
  assert.equal(oldTimer.cleared, true);
  assert.deepEqual(list.querySelectorAll(".undo-inline"), [made.node]);

  // Once the window ends the Undo goes, and the action is final.
  made.node.querySelector("button").focus();
  timers.at(-1).fn();
  assert.equal(list.querySelector(".undo-inline"), null);
  assert.equal(sandbox.undoOffered("handler:review"), null);
  assert.equal(gone, 1);
  assert.equal(document.activeElement, heading);
  assert.equal(restores.length, 2, "nothing more is restored");
}

async function typed() {
  mount(index, "dialog", 'id="confirm-dialog"');
  const dialog = $("#confirm-dialog");
  sandbox.guardDialog(dialog);
  const form = $("#confirm-form");
  const field = $("#confirm-typed-input");
  const error = $("#confirm-typed-error");
  assert.equal(dialog.getAttribute("role"), "alertdialog");
  assert.equal($("#confirm-typed").hidden, true, "hidden until a name is asked for");
  const opener = el("button", { type: "button", class: "btn danger" }, "Delete worker");
  body.append(opener);
  opener.focus();
  const ask = () => sandbox.confirmDialog({
    title: "Delete digital worker w1?",
    body: "Its profile goes, with its key and its audit log. Its data folder stays.",
    confirm: "Delete worker", danger: true, irreversible: true, typed: "w1",
  });

  let asked = ask();
  assert.ok(dialog.open);
  assert.equal($("#confirm-typed").hidden, false);
  assert.equal($("#confirm-typed-label").textContent, "To confirm, type w1");
  assert.equal(document.activeElement, field, "the first focus is in its field");
  assert.equal($("#confirm-ok").textContent, "Delete worker");
  assert.equal($("#confirm-ok").disabled, false, "the action stays enabled");

  // Another name is refused under the field; the dialog stays open.
  field.value = "w2";
  $("#confirm-ok").focus();
  let sent = await fire(form, "submit");
  assert.ok(sent.defaultPrevented);
  assert.ok(dialog.open);
  assert.equal(error.textContent, "Type w1 exactly as shown, or press Cancel.");
  assert.equal(field.getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, field);
  // Typing clears it, and isn't a change to discard: Escape cancels at once.
  field.value = "w";
  await fire(field, "input");
  assert.equal(error.textContent, "");
  assert.equal(field.hasAttribute("aria-invalid"), false);
  await fire(dialog, "keydown", { key: "Escape" });
  assert.equal(dialog.open, false);
  assert.equal(await asked, false);
  assert.equal(document.activeElement, opener);
  // Closed, its check is gone.
  assert.ok(!(await fire(form, "submit")).defaultPrevented);

  // The right name confirms; the field starts empty again.
  asked = ask();
  assert.equal(field.value, "");
  field.value = " w1 ";
  sent = await fire(form, "submit");
  assert.ok(!sent.defaultPrevented);
  dialog.returnValue = "ok";
  dialog.close();
  assert.equal(await asked, true);

  // A confirm with no name to type hides the field, and starts on Cancel when irreversible.
  asked = sandbox.confirmDialog({
    title: "Merge #12 anyway?", body: "It merges before main is fixed.", confirm: "Merge #12 anyway", irreversible: true,
  });
  assert.equal($("#confirm-typed").hidden, true);
  assert.equal(document.activeElement, $("#confirm-cancel"));
  await fire(dialog, "keydown", { key: "Escape" });
  assert.equal(await asked, false);
}

const parts = { busy, form, undo, typed };
const part = process.argv[2];
if (!parts[part]) {
  console.error(`usage: node tests/busy_forms_undo.test.cjs <${Object.keys(parts).join("|")}>`);
  process.exit(2);
}
parts[part]().then(() => console.log(`ok: ${part}`), (err) => {
  console.error(err);
  process.exit(1);
});
