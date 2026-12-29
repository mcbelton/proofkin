// First use of the dialogs on the whole page (#3595).
"use strict";
const assert = require("node:assert/strict");
const { $, Event, answer, context, document, load, navigate, pageErrors, settle } = require("./whole-page.cjs");

(async () => {
  const dialogs = document.querySelectorAll("dialog");
  assert.ok(dialogs.length >= 66);
  await load();
  assert.equal($("#settings").firstElementChild.id, "settings-template");
  for (const dialog of dialogs) {
    assert.ok(!dialog.open, dialog.id);
    assert.equal(dialog.children.length, 1, dialog.id);
    assert.equal(dialog.firstElementChild.localName, "template", dialog.id);
    assert.equal(document.getElementById(dialog.getAttribute("aria-labelledby")), null, dialog.id);
  }

  // Linking a folder checks for proposals, but doesn't open Checks when there are none.
  answer("GET /api/shares/shop/checks/proposed", { proposals: [] });
  assert.equal(await context.openChecksDetect("shop", null, true), false);
  assert.equal($("#checks-detect-form"), null);

  // A superseded agent read must not show an empty shell while the next one loads.
  answer("GET /api/factory/agents/first", { name: "first", has_draft: false });
  let finish;
  answer("GET /api/factory/agents/next", new Promise((resolve) => { finish = resolve; }));
  const first = context.openFactoryAgent("first");
  const next = context.openFactoryAgent("next");
  await first;
  assert.ok(!$("#factory-agent-dialog").open);
  assert.equal($("#factory-agent-h"), null);
  finish({ status: 503, body: { error: "Unavailable" } });
  await next;

  // The stand-in's dialogs are wired even when they are built before Settings.
  for (const name of ["standin-gap", "standin-grade"]) {
    const dialog = context.prepareDialog(`#${name}-dialog`);
    dialog.showModal();
    $(`#${name}-cancel`).click();
    await settle(2);
    assert.ok(!dialog.open, `${name}'s Cancel closes it before Settings is built`);
  }
  assert.equal($("#settings").firstElementChild.id, "settings-template");
  assert.deepEqual(pageErrors, []);

  // The invite's select used to be filled at startup. Neither its options nor its
  // listeners should multiply on a second visit.
  navigate("#settings");
  await settle();
  const open = $("#invite-open");
  open.click();
  const name = $("#invite-name");
  assert.ok($("#invite-dialog").open);
  assert.equal(document.activeElement, name);
  const options = $("#invite-effort").options.length;
  assert.ok(options > 1);
  document.scrolledTo = null;
  name.dispatchEvent(new Event("keydown", { key: "Escape", bubbles: true }));
  assert.ok(!$("#invite-dialog").open);
  assert.equal(document.activeElement, open);
  assert.equal(document.scrolledTo, null, "the page behind it stays where it was (#4551)");
  open.click();
  name.value = "laptop";
  $("#invite-cancel").click();
  assert.equal(document.activeElement, open);
  open.click();
  assert.equal($("#invite-name"), name);
  assert.equal(name.value, "laptop");
  assert.equal($("#invite-effort").options.length, options);
  $("#invite-add-folder").click();
  assert.equal($("#invite-folders").children.length, 1, "only one handler adds a row");
  name.value = "bad name";
  $("#invite-submit").click();
  assert.equal(name.getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, name);
  $("#invite-cancel").click();

  // A normal click isn't the prefilled draft that Find an agent can pass to New agent.
  navigate("#settings/workers");
  await settle();
  answer("GET /api/factory/templates", { templates: [] });
  $("#factory-new-btn").click();
  await settle();
  assert.ok($("#factory-new-dialog").open);
  assert.equal(document.activeElement, $("#factory-name"));
  $("#factory-new-cancel").click();
  assert.equal(document.activeElement, $("#factory-new-btn"));

  // No other dialog was built. Each setup resolves its accessible name and guards Escape.
  for (const dialog of dialogs) {
    if (!["invite-dialog", "factory-new-dialog", "standin-gap-dialog", "standin-grade-dialog"].includes(dialog.id)) {
      assert.equal(dialog.firstElementChild.localName, "template", dialog.id);
    }
    const selector = `#${dialog.id}`;
    context.prepareDialog(selector);
    const heading = dialog.querySelector(`#${dialog.getAttribute("aria-labelledby")}`);
    assert.ok(heading, `${selector} has its accessible name`);
    for (const id of dialog.getAttribute("aria-describedby")?.split(/\s+/) ?? []) {
      assert.ok(dialog.querySelector(`#${id}`), `${selector} has its description #${id}`);
    }
    context.prepareDialog(selector);
    assert.equal(document.getElementById(heading.id), heading);
    dialog.showModal();
    dialog.dispatchEvent(new Event("keydown", { key: "Escape", bubbles: true }));
    await settle(2);
    assert.ok(!dialog.open, `${selector} closes on Escape`);
  }
  await settle();
  assert.deepEqual(pageErrors, []);
  console.log("ok: dialog bodies are built once on first use");
})().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
