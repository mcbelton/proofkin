// Cases for images sent with a message (#1401, ui/app/62-images.js), run by tests/ui.rs: the
// composer's image box in Run task, Plan and Develop (the page's own submitComposer, api and
// ui/develop.js's developSend, on the small fake page of tests/fake-page.cjs with ui/index.html's
// composer), and the images a task, a plan step and a lead session's message were sent with,
// each opening full size. The agent's answers are played by a fake fetch, which records each
// request: the requests the Rust tests of turns send (src/ui/images.rs).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, installPopovers } = require("./fake-page.cjs");
const { app, loadApp, take } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

// ---------- files and images ----------
const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const png = (more) => Buffer.concat([Buffer.from(PNG), Buffer.from(more)]);
const jpeg = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46]);
const webp = Buffer.concat([Buffer.from("RIFF"), Buffer.from([0, 0, 0, 0]), Buffer.from("WEBPVP8 ")]);
/** A file as the browser gives one: picked, pasted or dropped. */
class File {
  constructor(name, bytes, type = "image/png") {
    Object.assign(this, { name, type, size: bytes.length, bytes });
  }
  async arrayBuffer() {
    return this.bytes.buffer.slice(this.bytes.byteOffset, this.bytes.byteOffset + this.bytes.length);
  }
}
const screen = png("the screen");
const base64 = (bytes) => bytes.toString("base64");

// ---------- the page ----------
installPopovers();
const requests = [];
let routes = {};
const toasts = [];
const sandbox = {
  document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, btoa, TextDecoder,
  innerWidth: 1280, innerHeight: 800, requestAnimationFrame: () => 0,
  signIn: Promise.resolve(), authLost: false, token: "token", composerBusy: false,
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, auth: options.headers?.Authorization,
      body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    const route = routes[`${request.method} ${p}`];
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body, bytes } = route(request);
    return {
      ok: status < 400, status, statusText: "",
      json: async () => body,
      arrayBuffer: async () => new Uint8Array(bytes).buffer,
    };
  },
  state: { mode: "task", me: { providers: ["copilot"] }, peers: [], tasks: [], runs: [] },
  chat: { active: "all", lookup: null, m365: { account: null } },
  // Run task's model picker (ui/models.js): the model it says was chosen.
  taskModelPicker: { selected: () => ({ model: "gpt-5.5", effort: null }) },
  planTrack: { ready: () => true, sync() {} },
  markdownShown: { chat: (text) => sandbox.el("div", { class: "md", text }) },
  // What a task card draws besides its images (as tests/task_activity.test.cjs plays them).
  openPlans: new Map(), pauseRequests: new Map(),
  resumeOffer: () => ({}), resumeCardLine: () => null, planResumeParts: () => ({ actions: [], line: null }),
  ICONS: {},
};
loadApp(sandbox);
const shownSessions = [];
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  upsertTask() {},
  // The composer as app.js's updateComposer leaves it, for the image box.
  updateComposer: () => sandbox.syncComposerImages(),
  checkPlan: async () => true,
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, statusNode: () => null, taskStatusText: () => "Done", reviewText: () => "",
  icon: () => null, chatRefs: () => ({}),
});
vm.runInContext(read("plan-text.js"), sandbox, { filename: "plan-text.js" });
vm.runInContext(read("menu.js"), sandbox, { filename: "menu.js" });
vm.runInContext(read("develop.js"), sandbox, { filename: "develop.js" });
// Develop's conversation as the agent answers it: what it shows is ui/develop.js's own, tested
// in tests/develop.test.cjs.
sandbox.developShow = (view) => shownSessions.push(view);
const tick = () => new Promise((resolve) => setImmediate(resolve));

mount(index, "form", 'class="composer" id="composer"');
mount(index, "dialog", 'id="image-view-dialog"');
for (const [select, values] of [["#provider", ["copilot"]], ["#target", ["#any"]]]) {
  $(select).replaceChildren(...values.map((value) => sandbox.el("option", { value, text: value })));
}
$("#send-btn").disabled = false;
// app.js's own wiring of the full-size view (checked against its source below).
sandbox.guardDialog($("#image-view-dialog"));
$("#image-view-close").addEventListener("click", () => $("#image-view-dialog").close());

const takes = "target=%23any&provider=copilot&model=gpt-5.5";
const box = () => $("#composer-images");
const thumbs = () => $("#composer-images-list").children;
const names = () => thumbs().map((li) => li.querySelector("img").getAttribute("alt"));
const posted = () => requests.filter((r) => r.method === "POST");

async function attachCases() {
  sandbox.state.mode = "task";
  sandbox.updateComposer();
  // Run task and Ask an agent share the card, its footer and its help.
  assert.equal(box().hidden, false);
  const plus = $("#composer-images-add");
  assert.equal(plus.getAttribute("aria-label"), "Attach to the message");
  assert.equal($("#composer-images-hint").textContent, "You can paste or drop images and documents here too.");
  assert.equal(plus.getAttribute("aria-describedby"), "composer-images-hint");
  assert.deepEqual(requests, []);
  routes[`GET /api/images/takes?${takes}`] = () => ({ body: { takes: true, reason: null } });
  routes["GET /api/attachments"] = () => ({ body: { topics: [], repos: [], m365: false, limits: {} } });

  // The + menu's Image opens the file picker, with the limits; a picked image shows as a
  // thumbnail named by its file.
  const file = $("#composer-images-file");
  assert.equal(file.getAttribute("accept"), "image/png,image/jpeg,image/gif,image/webp");
  let opened = 0;
  file.addEventListener("click", () => { opened += 1; });
  $("#composer-images-add-menu").showPopover();
  await tick();
  const image = document.activeElement;
  assert.match(image.textContent, /^ImagePNG, JPEG, GIF or WebP, up to 5 MB each, 5 per message$/);
  await fire(image, "click");
  assert.equal(opened, 1);
  assert.deepEqual(requests.splice(0).map((r) => r.path), ["/api/attachments"], "what the menu offers is read as it opens");
  file.files = [new File("screen.png", screen)];
  await fire(file, "change");
  assert.deepEqual(names(), ["screen.png"]);
  const img = thumbs()[0].querySelector("img");
  assert.equal(img.getAttribute("src"), `data:image/png;base64,${base64(screen)}`);
  assert.equal(file.value, "", "the same file can be picked again");
  // Images to send: the agent is asked whether Run task's choice takes them.
  assert.deepEqual(requests.splice(0).map((r) => [r.path, r.auth]), [[`/api/images/takes?${takes}`, "Bearer token"]]);
  assert.equal($("#composer-images-notice").hidden, true);

  // A pasted image (the clipboard's file) adds one; pasted text is the browser's own paste.
  sandbox.state.mode = "chat";
  sandbox.chat.active = "ask";
  sandbox.updateComposer();
  assert.ok($(".composer-footer").contains(plus));
  assert.ok($("#chat-help").contains($("#composer-images-hint")));
  const pasted = await fire($("#chat-input"), "paste", {
    clipboardData: { files: [], items: [{ kind: "string" }, { kind: "file", getAsFile: () => new File("image.png", png("pasted")) }] },
  });
  assert.equal(pasted.defaultPrevented, true);
  assert.ok($("#chat-card").contains(thumbs()[1]));
  sandbox.state.mode = "task";
  sandbox.chat.active = "all";
  sandbox.updateComposer();
  await tick();
  assert.deepEqual(requests.splice(0).map((r) => r.path), [`/api/images/takes?${takes}`],
    "back in Run task, check the task's model again");
  assert.ok($("#chat-help").contains($("#composer-images-hint")));
  const text = await fire($("#composer-input"), "paste", { clipboardData: { files: [], items: [{ kind: "string" }] } });
  assert.equal(text.defaultPrevented, false);
  assert.deepEqual(names(), ["screen.png", "image.png"]);

  // A file dragged over the composer can be dropped there; dropped on any of it, it adds one.
  const over = await fire($("#composer"), "dragover", { dataTransfer: { types: ["Files"] } });
  assert.equal(over.defaultPrevented, true);
  assert.match($("#composer").className, /image-drop/);
  const dropped = await fire($("#composer-input"), "drop", { dataTransfer: { types: ["Files"], files: [new File("photo.jpg", jpeg, "image/jpeg")] } });
  assert.equal(dropped.defaultPrevented, true);
  assert.doesNotMatch($("#composer").className, /image-drop/);
  assert.deepEqual(names(), ["screen.png", "image.png", "photo.jpg"]);
  assert.equal(thumbs()[2].querySelector("img").getAttribute("src"), `data:image/jpeg;base64,${base64(jpeg)}`);

  // Before anything is sent, the box refuses what the agent would, saying why and the limits:
  // known by its content, not its name or type, and at most 5 MB.
  const huge = Object.assign(new File("huge.png", screen), { size: 5 * 1024 * 1024 + 1 });
  await fire($("#composer-input"), "drop", { dataTransfer: { types: ["Files"], files: [new File("notes.png", Buffer.from("just text")), huge] } });
  assert.deepEqual(names(), ["screen.png", "image.png", "photo.jpg"]);
  const limits = "images are PNG, JPEG, GIF or WebP, up to 5 MB each, 5 per message.";
  assert.equal($("#composer-images-error").textContent,
    `notes.png isn't a PNG, JPEG, GIF or WebP image: ${limits} huge.png is larger than 5 MB: ${limits}`);
  assert.equal($("#composer-images-error").getAttribute("role"), "alert");
  // At most 5 to a message.
  file.files = [new File("a.webp", webp, "image/webp"), new File("b.png", png("b")), new File("c.png", png("c"))];
  await fire(file, "change");
  assert.deepEqual(names(), ["screen.png", "image.png", "photo.jpg", "a.webp", "b.png"]);
  assert.equal($("#composer-images-error").textContent, "c.png wasn't added: a message carries at most 5 images.");

  // Each thumbnail's image is named by its file and has its own Remove; removing one moves to
  // the next, and the last to the + button.
  for (const li of thumbs()) {
    const name = li.querySelector("img").getAttribute("alt");
    assert.equal(li.querySelector("button").getAttribute("aria-label"), `Remove ${name}`);
  }
  await fire(thumbs()[1].querySelector("button"), "click");
  assert.deepEqual(names(), ["screen.png", "photo.jpg", "a.webp", "b.png"]);
  assert.equal(document.activeElement.getAttribute("aria-label"), "Remove photo.jpg");
  assert.equal($("#composer-images-error").textContent, "");
  for (const name of ["b.png", "a.webp", "photo.jpg"]) {
    await fire(thumbs().find((li) => li.querySelector("img").getAttribute("alt") === name).querySelector("button"), "click");
  }
  assert.deepEqual(names(), ["screen.png"]);
  assert.equal(document.activeElement.getAttribute("aria-label"), "Remove screen.png");
  assert.deepEqual(requests, [], "the agent was asked once for the same choice");
}

async function runTaskCases() {
  // Run task: a picked image and a pasted one go with the prompt in POST /api/tasks, each as
  // { name, data }.
  const shot = png("pasted in Run task");
  await fire($("#composer-input"), "paste", {
    clipboardData: { files: [], items: [{ kind: "file", getAsFile: () => new File("image.png", shot) }] },
  });
  assert.deepEqual(names(), ["screen.png", "image.png"]);
  routes["POST /api/tasks"] = () => ({ body: { id: 7, target: "worker", images: [] } });
  $("#composer-input").value = "What is wrong on this screen?";
  await sandbox.submitComposer();
  const [sent] = requests.splice(0);
  assert.equal(sent.path, "/api/tasks");
  assert.equal(sent.body.provider, "copilot");
  assert.equal(sent.body.target, "#any");
  assert.equal(sent.body.model, "gpt-5.5");
  assert.equal(sent.body.prompt, "What is wrong on this screen?");
  assert.deepEqual(sent.body.images,
    [{ name: "screen.png", data: base64(screen) }, { name: "image.png", data: base64(shot) }]);
  // Sent: the box is empty for the next message.
  assert.deepEqual(names(), []);
  assert.equal($("#composer-input").value, "");

  // Without images, the request has none.
  $("#composer-input").value = "Add unit tests";
  await sandbox.submitComposer();
  assert.equal("images" in requests.splice(0)[0].body, false);
}

async function notTakenCases() {
  // A model that takes no images: the box says so before sending, in the agent's words.
  const blind = "target=%23any&provider=copilot&model=blind";
  const why = "blind can't take images: sees doesn't take images";
  routes[`GET /api/images/takes?${blind}`] = () => ({ body: { takes: false, reason: why } });
  sandbox.taskModelPicker.selected = () => ({ model: "blind", effort: null });
  await fire($("#model"), "change");
  assert.deepEqual(requests, [], "nothing is asked without images");
  await fire($("#composer-input"), "paste", { clipboardData: { files: [new File("screen.png", screen)] } });
  assert.deepEqual(requests.splice(0).map((r) => r.path), [`/api/images/takes?${blind}`]);
  const notice = $("#composer-images-notice");
  assert.equal(notice.hidden, false);
  assert.equal(notice.getAttribute("aria-live"), "polite");
  assert.equal($("#composer-images-why").textContent, `These images can't go with this message: ${why}.`);
  const without = $("#composer-images-without");
  assert.equal(without.hidden, false);
  assert.equal(without.textContent, "Send without images");

  // Send doesn't send them: it goes to Send without images, which sends the message alone.
  $("#composer-input").value = "Why does it fail?";
  await sandbox.submitComposer();
  assert.deepEqual(posted(), []);
  assert.equal(document.activeElement, without);
  await fire(without, "click");
  const [alone] = requests.splice(0);
  assert.equal(alone.path, "/api/tasks");
  assert.equal(alone.body.prompt, "Why does it fail?");
  assert.equal("images" in alone.body, false);
  assert.deepEqual(names(), []);
  assert.equal(notice.hidden, true);

  // Back on a model that takes them, the notice goes; the agent's own refusal shows in its
  // words, with Send without images, and what was typed stays.
  sandbox.taskModelPicker.selected = () => ({ model: "gpt-5.5", effort: null });
  await fire($("#model"), "change");
  const refusal = "worker can't take images: sees doesn't take images. Send the message without its images, or choose a provider and model that take them.";
  routes["POST /api/tasks"] = () => ({ status: 400, body: { error: refusal } });
  await fire($("#composer-input"), "paste", { clipboardData: { files: [new File("screen.png", screen)] } });
  requests.splice(0);
  $("#composer-input").value = "Look again";
  await sandbox.submitComposer();
  assert.deepEqual(requests.splice(0).map((r) => r.body.images), [[{ name: "screen.png", data: base64(screen) }]]);
  assert.equal($("#composer-images-why").textContent, refusal);
  assert.equal($("#composer-images-why").getAttribute("role"), "alert");
  assert.equal($("#composer-input").value, "Look again");
  assert.deepEqual(names(), ["screen.png"]);
  assert.equal(document.activeElement, without);
  routes["POST /api/tasks"] = () => ({ body: { id: 8, target: "worker" } });
  await fire(without, "click");
  assert.equal("images" in requests.splice(0)[0].body, false);
  assert.deepEqual(names(), []);
}

async function planCases() {
  // Plan: the images are kept with the plan, and each step a model runs carries them all.
  sandbox.state.mode = "plan";
  sandbox.updateComposer();
  assert.equal($("#composer-images-note").textContent, "They are kept with the plan and go to each step a model runs.");
  await fire($("#composer-input"), "paste", { clipboardData: { files: [new File("screen.png", screen), new File("photo.jpg", jpeg)] } });
  assert.deepEqual(requests, [], "the agent decides for each step as the plan runs");
  routes["POST /api/plans"] = () => ({ body: { steps: { fix: 1, ok: 2, docs: 3 } } });
  const text = "fix @alice:app Make the parser accept empty input\nok approve @me after=fix Sign it off\ndocs @bob:app after=fix Write the docs";
  $("#composer-input").value = text;
  await sandbox.submitComposer();
  const both = [{ request: 0 }, { request: 1 }];
  assert.deepEqual(JSON.parse(JSON.stringify(requests.splice(0)[0].body)), {
    text, images: [{ name: "screen.png", data: base64(screen) }, { name: "photo.jpg", data: base64(jpeg) }],
    step_images: { fix: both, docs: both },
  });
  // Chat to all peers takes no images: the box hides.
  sandbox.state.mode = "chat";
  sandbox.updateComposer();
  assert.equal(box().hidden, true);
}

async function developCases() {
  // Develop: the image goes with the message to the open session, in the request
  // POST /api/develop/sessions/{id}/messages with { text, images }.
  vm.runInContext('developState.open = { id: "s1", messages: [] }', sandbox);
  routes["GET /api/images/takes?session=s1"] = () => ({ body: { takes: true, reason: null } });
  sandbox.state.mode = "develop";
  sandbox.updateComposer();
  assert.equal(box().hidden, false);
  await fire($("#develop-input"), "paste", { clipboardData: { files: [new File("screen.png", screen)] } });
  assert.deepEqual(requests.splice(0).map((r) => r.path), ["/api/images/takes?session=s1"]);
  const view = { id: "s1", messages: [{ role: "owner", text: "What is wrong on this screen?", at_ms: 1,
    images: [{ name: "screen.png", media_type: "image/png", size: screen.length, url: "/api/develop/sessions/s1/messages/0/images/0" }] }] };
  routes["POST /api/develop/sessions/s1/messages"] = () => ({ body: view });
  $("#develop-input").value = "What is wrong on this screen?";
  await sandbox.submitComposer();
  assert.deepEqual(requests.splice(0).map((r) => [r.path, r.body]), [["/api/develop/sessions/s1/messages",
    { text: "What is wrong on this screen?", images: [{ name: "screen.png", data: base64(screen) }] }]]);
  assert.equal(shownSessions.length, 1);
  assert.deepEqual(names(), []);
  // Without images, the message alone, as before.
  $("#develop-input").value = "And the next one?";
  await sandbox.submitComposer();
  assert.deepEqual(requests.splice(0)[0].body, { text: "And the next one?" });

  // The message shows its image in the conversation, named by it.
  routes["GET /api/develop/sessions/s1/messages/0/images/0"] = () => ({ bytes: screen });
  const message = sandbox.developMessageNode(view.messages[0], view);
  const list = message.querySelector("ul.image-thumbs");
  assert.equal(list.getAttribute("aria-label"), "Images you sent");
  await tick();
  assert.equal(list.querySelector("img").getAttribute("alt"), "screen.png");
  assert.equal(list.querySelector("img").getAttribute("src"), `data:image/png;base64,${base64(screen)}`);
  requests.splice(0);
}

async function shownCases() {
  // A task's card shows the images it was sent with, each a thumbnail named by its image, read
  // signed in as the page is.
  const image = { name: "screen.png", media_type: "image/png", size: screen.length, sha256: "ab", url: "/api/tasks/9/images/0" };
  routes["GET /api/tasks/9/images/0"] = () => ({ bytes: screen });
  const card = sandbox.taskNode({ id: 9, provider: "copilot", target: "worker", status: "done", started_ms: 1,
    finished_ms: 2, prompt: "What is wrong?", images: [image] });
  document.body.append(card);
  const list = card.querySelector("ul.image-thumbs");
  assert.equal(list.getAttribute("aria-label"), "Images sent with task #9");
  assert.equal(list.getAttribute("role"), "list");
  const open = list.querySelector("button.image-open");
  assert.equal(open.id, "task-9-image-0");
  const thumb = open.querySelector("img");
  assert.equal(thumb.getAttribute("alt"), "screen.png");
  await tick();
  assert.deepEqual(requests.splice(0).map((r) => [r.path, r.auth]), [["/api/tasks/9/images/0", "Bearer token"]]);
  assert.equal(thumb.getAttribute("src"), `data:image/png;base64,${base64(screen)}`);
  // A plan step's card says which step.
  routes["GET /api/tasks/10/images/0"] = () => ({ bytes: screen });
  const step = sandbox.taskNode({ id: 10, step: "fix", plan: "p", provider: "copilot", target: "worker", status: "waiting",
    started_ms: 1, prompt: "Fix it", images: [{ ...image, url: "/api/tasks/10/images/0" }] });
  assert.equal(step.querySelector("ul.image-thumbs").getAttribute("aria-label"), "Images sent with step fix");
  await tick();
  requests.splice(0);

  // The thumbnail opens it full size, with its name and size; the image is read once.
  open.focus();
  await fire(open, "click");
  const dialog = $("#image-view-dialog");
  assert.equal(dialog.open, true);
  assert.equal($("#image-view-h").textContent, "screen.png");
  assert.equal($("#image-view-about").textContent, `image/png · ${screen.length} bytes`);
  assert.equal($("#image-view-img").getAttribute("alt"), "screen.png");
  assert.equal($("#image-view-img").getAttribute("src"), `data:image/png;base64,${base64(screen)}`);
  assert.deepEqual(requests, [], "already read for the thumbnail");
  assert.equal(document.activeElement, $("#image-view-close"));
  // Escape closes it, and focus goes back to the thumbnail.
  const escape = await fire(dialog, "keydown", { key: "Escape" });
  assert.equal(escape.defaultPrevented, true);
  assert.equal(dialog.open, false);
  assert.equal(document.activeElement, open);
  // So does Close.
  await fire(open, "click");
  await fire($("#image-view-close"), "click");
  assert.equal(dialog.open, false);
  assert.equal(document.activeElement, open);

  // An image that can't be read says why, and keeps its name.
  routes["GET /api/tasks/11/images/0"] = () => ({ status: 404, body: { error: "there is no such image" } });
  const gone = sandbox.taskNode({ id: 11, provider: "copilot", target: "worker", status: "done", started_ms: 1,
    finished_ms: 2, prompt: "Gone", images: [{ ...image, url: "/api/tasks/11/images/0" }] });
  await tick();
  const missing = gone.querySelector("img");
  assert.equal(missing.getAttribute("alt"), "screen.png");
  assert.equal(missing.getAttribute("title"), "screen.png couldn't be shown: there is no such image");
  requests.splice(0);
}

function wiringCases() {
  // app.js syncs the box with the composer, guards the full-size view and closes it with Close.
  assert.match(take("updateComposer"), /syncComposerImages\(\);/);
  assert.match(app, /for \(const id of \[[^\]]*"#image-view-dialog"[^\]]*\]\) guardDialog\(\$\(id\)\);/);
  assert.match(app, /\$\("#image-view-close"\)\.addEventListener\("click", \(\) => \$\("#image-view-dialog"\)\.close\(\)\);/);
  // Every box whose message a model answers has one, and sends its images.
  for (const slot of ["composer-images", "plan-draft-images", "idea-images", "standin-try-images"]) {
    assert.ok(index.includes(`<div id="${slot}" hidden></div>`), slot);
  }
  assert.match(take("submitPlanDraft"), /images: sent/);
  assert.match(read("idea.js"), /\.\.\.\(sent\.length \? \{ images: sent \} : \{\}\)/);
  assert.match(read("standin.js"), /\.\.\.\(sent\.length \? \{ images: sent \} : \{\}\)/);
  // The idea's page shows its images.
  assert.match(read("idea.js"), /imageShownList\(images, "Images sent with the problem", "idea-image"\)/);
}

(async () => {
  await attachCases();
  await runTaskCases();
  await notTakenCases();
  await planCases();
  await developCases();
  await shownCases();
  wiringCases();
  assert.deepEqual(requests, []);
  console.log("ok: images with a message");
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
