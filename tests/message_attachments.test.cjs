// Cases for documents, knowledge topics and links attached to a message (#1840,
// ui/app/63-attach.js), run by tests/ui.rs: the composer's + button beside its text box, its
// menu by keyboard (ui/menu.js), the documents it refuses before anything is sent, a Proofkin
// plan's .plan file taken as text (#2332), the forms
// that pick a knowledge topic, a link and a Microsoft 365 file, the requests Run task and
// Develop send them with, Try it taking everything but knowledge topics (#3561), Run plan taking
// images only, a sent message showing them by name, and a plan draft's offers to save one as a
// knowledge topic. On the small fake page of tests/fake-page.cjs with ui/index.html's composer;
// the agent's answers are played by a fake fetch, which records each request.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount, installPopovers } = require("./fake-page.cjs");
const { loadApp, take } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const index = read("index.html");

// ---------- files ----------
/** A file as the browser gives one: picked, pasted or dropped. */
class File {
  constructor(name, bytes, type = "") {
    Object.assign(this, { name, type, size: bytes.length, bytes });
  }
  async arrayBuffer() {
    return this.bytes.buffer.slice(this.bytes.byteOffset, this.bytes.byteOffset + this.bytes.length);
  }
}
const pdf = Buffer.from("%PDF-1.7\n1 0 obj << >> endobj\n");
const docx = Buffer.concat([Buffer.from([0x50, 0x4b, 0x03, 0x04]), Buffer.from("word/document.xml")]);
const markdown = Buffer.from("# Albums\n\nThe albums page lists them by year.\n");
const text = Buffer.from("Ship the export before Friday.\n");
const base64 = (bytes) => bytes.toString("base64");
const DOCS = "documents are PDF, Word (.docx), Markdown (.md) or text (.txt, .plan), up to 10 MB each, 5 per message.";

// ---------- the page ----------
installPopovers();
const requests = [];
const routes = {};
const sandbox = {
  document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, btoa, TextDecoder,
  innerWidth: 1280, innerHeight: 800, requestAnimationFrame: () => 0,
  signIn: Promise.resolve(), authLost: false, token: "token", composerBusy: false,
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body ? JSON.parse(options.body) : undefined };
    requests.push(request);
    const route = routes[`${request.method} ${p}`];
    assert.ok(route, `no answer for ${request.method} ${p}`);
    const { status = 200, body } = await route(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  state: { mode: "task", me: { providers: ["copilot"] }, peers: [], tasks: [], runs: [] },
  chat: { active: "all", lookup: null, m365: { account: null } },
  taskModelPicker: { selected: () => ({ model: "gpt-5.5", effort: null }) },
  planTrack: { ready: () => true, sync() {} },
  markdownShown: { chat: (t) => sandbox.el("div", { class: "md", text: t }) },
  openPlans: new Map(), pauseRequests: new Map(),
  resumeOffer: () => ({}), resumeCardLine: () => null, planResumeParts: () => ({ actions: [], line: null }),
  ICONS: {},
};
loadApp(sandbox);
const toasts = [];
Object.assign(sandbox, {
  showAuthError: () => assert.fail("the agent refused the page's token"),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  upsertTask() {},
  updateComposer: () => sandbox.syncComposerImages(),
  checkPlan: async () => true,
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, statusNode: () => null, taskStatusText: () => "Done", reviewText: () => "",
  icon: () => null, chatRefs: () => ({}),
});
vm.runInContext(read("plan-text.js"), sandbox, { filename: "plan-text.js" });
vm.runInContext(read("menu.js"), sandbox, { filename: "menu.js" });
vm.runInContext(read("develop.js"), sandbox, { filename: "develop.js" });
sandbox.developShow = () => {};
const tick = () => new Promise((resolve) => setImmediate(resolve));
const settle = async () => {
  for (let i = 0; i < 4; i += 1) await tick();
};

mount(index, "form", 'class="composer" id="composer"');
for (const [select, values] of [["#provider", ["copilot"]], ["#target", ["#any"]]]) {
  $(select).replaceChildren(...values.map((value) => sandbox.el("option", { value, text: value })));
}
$("#send-btn").disabled = false;

const plus = () => $("#composer-images-add");
const menu = () => $("#composer-images-add-menu");
const items = () => menu().querySelectorAll("[role^='menuitem']");
const itemNamed = (name) => items().find((item) => item.querySelector(".menu-text span").textContent === name);
const attached = () => $("#composer-images-attached");
const shown = () => attached().children.map((li) => [li.querySelector(".badge").textContent, li.querySelector(".attach-name").textContent]);
const error = () => $("#composer-images-error").textContent;
const posted = () => requests.filter((r) => r.method === "POST");

routes["GET /api/attachments"] = () => ({
  body: {
    topics: [{ name: "deploys", chars: 900, sharing: { scope: "own" } }, { name: "albums", chars: 300, sharing: { scope: "any" } }],
    repos: [{ folder: "shop", repo: "acme/shop", host: "github.com" }],
    m365: true,
  },
});
routes["GET /api/images/takes?target=%23any&provider=copilot&model=gpt-5.5"] = () => ({ body: { takes: true, reason: null } });

async function openMenu() {
  menu().showPopover();
  await settle();
}

async function menuCases() {
  sandbox.state.mode = "task";
  sandbox.updateComposer();
  // The + button sits in the footer, reached by Tab: a button with a name that opens a
  // menu.
  const button = plus();
  assert.equal(button.localName, "button");
  assert.equal(button.getAttribute("type"), "button");
  assert.equal(button.getAttribute("aria-label"), "Attach to the message");
  assert.equal(button.getAttribute("aria-haspopup"), "menu");
  assert.equal(button.getAttribute("aria-controls"), "composer-images-add-menu");
  assert.ok($(".composer-footer").contains(button));
  assert.ok($(".composer-card").contains(attached()));
  assert.equal(button.hasAttribute("tabindex"), false);
  assert.deepEqual(requests, [], "nothing is asked before the menu opens");

  // Open, it reads what it may offer, and Microsoft 365 shows since Work IQ is signed in; the
  // first item has focus.
  await openMenu();
  assert.deepEqual(requests.splice(0).map((r) => r.path), ["/api/attachments"]);
  assert.equal(menu().getAttribute("role"), "menu");
  assert.deepEqual(items().map((item) => item.querySelector(".menu-text span").textContent),
    ["Image", "Document", "Document from Microsoft 365", "Knowledge topic", "Link"]);
  for (const item of items()) {
    assert.equal(item.localName, "button", "Enter picks it, as a button's click");
    assert.equal(item.getAttribute("role"), "menuitem");
  }
  assert.equal(document.activeElement, items()[0]);
  assert.match(itemNamed("Document").textContent, /PDF, Word \(\.docx\), Markdown \(\.md\) or text \(\.txt, \.plan\), up to 10 MB each, 5 per message$/);

  // Arrow keys move, round the ends; Home and End go to them.
  const key = (k) => fire(document.activeElement, "keydown", { key: k });
  await key("ArrowDown");
  assert.equal(document.activeElement, itemNamed("Document"));
  await key("ArrowUp");
  await key("ArrowUp");
  assert.equal(document.activeElement, itemNamed("Link"));
  await key("ArrowDown");
  assert.equal(document.activeElement, itemNamed("Image"));
  await key("End");
  assert.equal(document.activeElement, itemNamed("Link"));
  await key("Home");
  assert.equal(document.activeElement, itemNamed("Image"));

  // Escape closes it, and focus goes back to the + button.
  const escape = await key("Escape");
  assert.equal(escape.defaultPrevented, true);
  assert.equal(menu().hasAttribute("data-popover-open"), false);
  assert.equal(document.activeElement, button);

  // Document opens the documents' picker, which takes their kinds, a Proofkin plan (.plan) among
  // text (#2332); the menu closes.
  const picker = $("#composer-images-doc-file");
  assert.equal(picker.getAttribute("accept").split(",").slice(0, 5).join(","), ".pdf,.docx,.md,.txt,.plan");
  let opened = 0;
  picker.addEventListener("click", () => { opened += 1; });
  await openMenu();
  await fire(itemNamed("Document"), "click");
  assert.equal(opened, 1);
  assert.equal(menu().hasAttribute("data-popover-open"), false);
  assert.equal(document.activeElement, button);
  assert.deepEqual(requests, [], "what the menu offers is read once");
}

async function documentCases() {
  // A picked document shows by name, with its kind, size and its own Remove.
  const picker = $("#composer-images-doc-file");
  picker.files = [new File("spec.pdf", pdf, "application/pdf")];
  await fire(picker, "change");
  assert.deepEqual(shown(), [["Document", "spec.pdf"]]);
  assert.equal(attached().getAttribute("aria-label"), "Attachments to send");
  assert.equal(attached().children[0].querySelector("button").getAttribute("aria-label"), "Remove spec.pdf");
  assert.equal(picker.value, "", "the same file can be picked again");

  // Dropped and pasted, documents go with the documents and images with the images.
  sandbox.state.mode = "chat";
  sandbox.chat.active = "ask";
  sandbox.updateComposer();
  assert.ok($("#chat-card .composer-footer").contains(plus()));
  assert.ok($("#chat-card").contains(attached()));
  await fire($("#chat-input"), "drop", { dataTransfer: { types: ["Files"], files: [new File("notes.md", markdown)] } });
  assert.deepEqual(shown(), [["Document", "spec.pdf"], ["Document", "notes.md"]]);
  sandbox.state.mode = "task";
  sandbox.chat.active = "all";
  sandbox.updateComposer();
  assert.ok($(".composer-footer").contains(plus()));
  const pasted = await fire($("#composer-input"), "paste", {
    clipboardData: { files: [], items: [{ kind: "file", getAsFile: () => new File("todo.txt", text, "text/plain") }] },
  });
  assert.equal(pasted.defaultPrevented, true);
  assert.deepEqual(shown(), [["Document", "spec.pdf"], ["Document", "notes.md"], ["Document", "todo.txt"]]);
  assert.equal($("#composer-images-list").hidden, true, "no image was added");

  // What the agent would refuse is refused before anything is sent, each saying why: another
  // kind, over 10 MB, or named as a kind it isn't by its content.
  const big = Object.assign(new File("big.pdf", pdf, "application/pdf"), { size: 10 * 1024 * 1024 + 1 });
  await fire($("#composer"), "drop", {
    dataTransfer: {
      types: ["Files"],
      files: [new File("archive.zip", docx, "application/zip"), big, new File("fake.pdf", text), new File("plan.docx", text)],
    },
  });
  assert.equal(error(), [
    "archive.zip isn't an image or a document a message can carry: images are PNG, JPEG, GIF or WebP, up to 5 MB each, 5 per message; " + DOCS,
    `big.pdf is larger than 10 MB: ${DOCS}`,
    `fake.pdf is named as a PDF but isn't one: ${DOCS}`,
    `plan.docx is named as a Word document but isn't one: ${DOCS}`,
  ].join(" "));
  assert.equal($("#composer-images-error").getAttribute("role"), "alert");
  assert.deepEqual(shown().map(([, name]) => name), ["spec.pdf", "notes.md", "todo.txt"]);

  // At most 5 documents: the sixth is refused, naming it.
  picker.files = [new File("plan.docx", docx), new File("extra.md", markdown), new File("sixth.txt", text)];
  await fire(picker, "change");
  assert.deepEqual(shown().map(([, name]) => name), ["spec.pdf", "notes.md", "todo.txt", "plan.docx", "extra.md"]);
  assert.equal(error(), "sixth.txt wasn't added: a message carries at most 5 documents.");

  // Remove takes one out, and focus moves to the next Remove.
  await fire(attached().children[4].querySelector("button"), "click");
  assert.deepEqual(shown().map(([, name]) => name), ["spec.pdf", "notes.md", "todo.txt", "plan.docx"]);
  assert.equal(document.activeElement.getAttribute("aria-label"), "Remove plan.docx");
  assert.deepEqual(posted(), [], "nothing was sent");
  requests.splice(0);
}

async function topicCases() {
  // Knowledge topic opens a form under the box: the profile's topics to pick from, its label
  // above, its hint below, Cancel left of the primary button. Escape leaves it, back on +.
  await openMenu();
  await fire(itemNamed("Knowledge topic"), "click");
  await settle();
  const form = $("#composer-images-pick");
  assert.equal(form.hidden, false);
  assert.equal(form.getAttribute("aria-label"), "Attach a knowledge topic");
  const select = $("#composer-images-topic");
  assert.equal(document.activeElement, select);
  assert.deepEqual(select.querySelectorAll("option").map((o) => o.value), ["deploys", "albums"]);
  assert.equal(select.closest("label").querySelector("span").textContent, "Knowledge topic");
  assert.deepEqual(form.querySelector(".form-actions").children.map((b) => [b.textContent, b.className]),
    [["Cancel", "btn small"], ["Attach topic", "btn small primary"]]);
  const escape = await fire(select, "keydown", { key: "Escape" });
  assert.equal(escape.defaultPrevented, true);
  assert.equal(escape.stopped, true, "the dialog or form around it stays open");
  assert.equal(form.hidden, true);
  assert.equal(document.activeElement, plus());

  await openMenu();
  await fire(itemNamed("Knowledge topic"), "click");
  await settle();
  $("#composer-images-topic").value = "deploys";
  await fire($("#composer-images-pick-add"), "click");
  assert.deepEqual(shown().at(-1), ["Topic", "deploys"]);
  assert.equal($("#composer-images-pick").hidden, true);
  // Attached once: the form offers the others only.
  await openMenu();
  await fire(itemNamed("Knowledge topic"), "click");
  await settle();
  assert.deepEqual($("#composer-images-topic").querySelectorAll("option").map((o) => o.value), ["albums"]);
  await fire($("#composer-images-pick-cancel"), "click");
  assert.equal(document.activeElement, plus());
  assert.deepEqual(requests, []);
}

async function linkCases() {
  // Link: the agent checks it as it is added; a refusal shows in the form in its words, and
  // what was typed stays.
  await openMenu();
  await fire(itemNamed("Link"), "click");
  await settle();
  const input = $("#composer-images-link");
  assert.equal(document.activeElement, input);
  assert.match($("#composer-images-link-hint").textContent, /acme\/shop/);
  const refusal = "github.com/acme/other isn't a repository this profile links: link it first";
  routes["POST /api/attachments/link"] = ({ body }) => (body.url.includes("other")
    ? { status: 400, body: { error: refusal } }
    : { body: { link: { source: "link", name: "acme/shop#7", title: "Checkout fails on empty carts", chars: 120 } } });
  input.value = "https://github.com/acme/other/issues/1";
  await fire($("#composer-images-pick-add"), "click");
  assert.equal($("#composer-images-pick-error").textContent, refusal);
  assert.equal($("#composer-images-pick-error").getAttribute("role"), "alert");
  assert.equal(input.value, "https://github.com/acme/other/issues/1");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  // Enter in the field attaches it, and sends no message.
  input.value = "https://github.com/acme/shop/issues/7";
  const enter = await fire(input, "keydown", { key: "Enter" });
  assert.equal(enter.defaultPrevented, true);
  await settle();
  assert.deepEqual(requests.splice(0).map((r) => [r.path, r.body]), [
    ["/api/attachments/link", { url: "https://github.com/acme/other/issues/1" }],
    ["/api/attachments/link", { url: "https://github.com/acme/shop/issues/7" }],
  ]);
  assert.deepEqual(shown().at(-1), ["Link", "acme/shop#7"]);
  assert.equal($("#composer-images-pick").hidden, true);
}

async function m365Cases() {
  // Document from Microsoft 365: Work IQ finds Word and PDF files, and the one picked is
  // checked as it is added; it counts with the documents.
  await openMenu();
  await fire(itemNamed("Document from Microsoft 365"), "click");
  await settle();
  const url = "https://contoso.sharepoint.com/sites/Team/Shared%20Documents/Board.docx";
  routes["GET /api/attachments/m365?query=board"] = () => ({ body: { files: [{ name: "Board.docx", url, label: "General" }] } });
  routes["POST /api/attachments/m365"] = () => ({ body: { file: { name: "Board.docx", url, kind: "word", size: 2048, label: "General" } } });
  $("#composer-images-m365-query").value = "board";
  await fire($("#composer-images-pick-add"), "click");
  assert.equal($("#composer-images-m365-status").textContent, "1 file found.");
  const choose = $("#composer-images-m365-results").querySelector("button");
  assert.equal(choose.getAttribute("aria-label"), "Attach Board.docx");
  await fire(choose, "click");
  assert.deepEqual(requests.splice(0).map((r) => [r.method, r.path, r.body]), [
    ["GET", "/api/attachments/m365?query=board", undefined],
    ["POST", "/api/attachments/m365", { url }],
  ]);
  assert.deepEqual(shown().at(-1), ["Microsoft 365", "Board.docx"]);
  // Five documents now, with the file: a sixth is refused.
  await fire($("#composer-input"), "drop", { dataTransfer: { types: ["Files"], files: [new File("more.md", markdown)] } });
  assert.equal(error(), "more.md wasn't added: a message carries at most 5 documents.");
}

let sentItems = null;

async function runTaskCases() {
  // Run task sends them with the prompt in POST /api/tasks, as `attachments`.
  sentItems = sandbox.composerImages().attachedItems();
  routes["POST /api/tasks"] = () => ({ body: { id: 7, target: "worker" } });
  $("#composer-input").value = "Plan the albums page";
  await sandbox.submitComposer();
  const [sent] = requests.splice(0).filter((r) => r.method === "POST");
  assert.equal(sent.path, "/api/tasks");
  assert.deepEqual(sent.body.attachments, {
    documents: [
      { name: "spec.pdf", data: base64(pdf) }, { name: "notes.md", data: base64(markdown) },
      { name: "todo.txt", data: base64(text) }, { name: "plan.docx", data: base64(docx) },
    ],
    m365: ["https://contoso.sharepoint.com/sites/Team/Shared%20Documents/Board.docx"],
    topics: ["deploys"],
    links: ["https://github.com/acme/shop/issues/7"],
  });
  assert.equal("images" in sent.body, false);
  // Sent: the box is empty for the next message, which goes without any.
  assert.equal(attached().hidden, true);
  $("#composer-input").value = "Add unit tests";
  await sandbox.submitComposer();
  assert.equal("attachments" in requests.splice(0)[0].body, false);
}

async function planFileCases() {
  // A Proofkin plan (.plan, in any case, #2332) is a text document: picked, or dropped whatever
  // type the browser gives it, it shows and is sent under its own name, for the agent to read as
  // text; one whose content isn't text is refused as the text document it is named as.
  const plan = Buffer.from("about: Ship the CSV export\n\nbuild @w1:app Add the export\n");
  const picker = $("#composer-images-doc-file");
  picker.files = [new File("release.plan", plan)];
  await fire(picker, "change");
  await fire($("#composer-input"), "drop", {
    dataTransfer: {
      types: ["Files"],
      files: [new File("Nightly.PLAN", plan, "application/octet-stream"), new File("broken.plan", Buffer.from("bin\0ary"))],
    },
  });
  assert.deepEqual(shown(), [["Document", "release.plan"], ["Document", "Nightly.PLAN"]]);
  assert.equal(error(), `broken.plan is named as a text document but isn't one: ${DOCS}`);
  routes["POST /api/tasks"] = () => ({ body: { id: 8, target: "worker" } });
  $("#composer-input").value = "Check the release plan";
  await sandbox.submitComposer();
  const [sent] = requests.splice(0).filter((r) => r.method === "POST");
  assert.deepEqual(sent.body.attachments, {
    documents: [{ name: "release.plan", data: base64(plan) }, { name: "Nightly.PLAN", data: base64(plan) }],
  });
}

async function planModeCases() {
  // Run plan takes images only: the menu says so on what it can't attach, a document is
  // refused, and what was attached before stops the plan until it is removed.
  sandbox.state.mode = "task";
  sandbox.updateComposer();
  await fire($("#composer-input"), "drop", { dataTransfer: { types: ["Files"], files: [new File("spec.pdf", pdf)] } });
  sandbox.state.mode = "plan";
  sandbox.updateComposer();
  await openMenu();
  for (const name of ["Document", "Document from Microsoft 365", "Knowledge topic", "Link"]) {
    assert.equal(itemNamed(name).getAttribute("aria-disabled"), "true", name);
    assert.equal(itemNamed(name).querySelector(".menu-hint").textContent, "Run plan takes images only");
  }
  assert.equal(itemNamed("Image").hasAttribute("aria-disabled"), false);
  assert.equal(document.activeElement, itemNamed("Image"), "focus goes to the first it can pick");
  await fire(itemNamed("Knowledge topic"), "click");
  assert.equal($("#composer-images-pick").hidden, true);
  menu().hidePopover();
  await fire($("#composer-input"), "drop", { dataTransfer: { types: ["Files"], files: [new File("notes.md", markdown)] } });
  assert.equal(error(), "notes.md wasn't added: Run plan takes images only.");
  routes["POST /api/plans"] = () => assert.fail("a plan doesn't go with documents");
  $("#composer-input").value = "fix @alice:app Make the parser accept empty input";
  await sandbox.submitComposer();
  assert.deepEqual(posted(), []);
  assert.equal(error(), "Run plan takes images only: remove the documents, knowledge topics and links to send this message.");
  assert.equal(document.activeElement.getAttribute("aria-label"), "Remove spec.pdf");
  await fire(document.activeElement, "click");
  assert.equal(document.activeElement, plus());
  requests.splice(0);
}

async function developCases() {
  // Develop: the topic goes with the message to the open session, and the message shows what
  // was attached by name.
  vm.runInContext('developState.open = { id: "s1", messages: [] }', sandbox);
  routes["GET /api/images/takes?session=s1"] = () => ({ body: { takes: true, reason: null } });
  sandbox.state.mode = "develop";
  sandbox.updateComposer();
  await openMenu();
  assert.equal(itemNamed("Knowledge topic").hasAttribute("aria-disabled"), false);
  await fire(itemNamed("Knowledge topic"), "click");
  await settle();
  $("#composer-images-topic").value = "albums";
  await fire($("#composer-images-pick-add"), "click");
  const told = { source: "topic", name: "albums", chars: 300, sha256: "ab" };
  const view = { id: "s1", messages: [{ role: "owner", text: "Plan it", at_ms: 1, attachments: [told] }] };
  routes["POST /api/develop/sessions/s1/messages"] = () => ({ body: view });
  $("#develop-input").value = "Plan it";
  await sandbox.submitComposer();
  assert.deepEqual(requests.splice(0).filter((r) => r.method === "POST").map((r) => r.body),
    [{ text: "Plan it", attachments: { topics: ["albums"] } }]);
  const list = sandbox.developMessageNode(view.messages[0], view).querySelector("ul.attach-shown");
  assert.equal(list.getAttribute("aria-label"), "What you attached");
  assert.deepEqual(list.children.map((li) => li.textContent), ["Topicalbums"]);
}

function shownCases() {
  // A task's card shows what it was sent with by name, its labels and size in the tooltip.
  const card = sandbox.taskNode({
    id: 9, provider: "copilot", target: "worker", status: "done", started_ms: 1, finished_ms: 2, prompt: "Plan it",
    attachments: [
      { source: "document", name: "spec.pdf", chars: 2048, sha256: "a" },
      { source: "link", name: "acme/shop#7", chars: 120, sha256: "b" },
      { source: "document", name: "Board.docx", chars: 10, sha256: "c", labels: ["General"] },
    ],
  });
  const list = card.querySelector("ul.attach-shown");
  assert.equal(list.getAttribute("aria-label"), "Attached to task #9");
  assert.equal(list.getAttribute("role"), "list");
  assert.deepEqual(list.children.map((li) => [li.querySelector(".badge").textContent, li.querySelector(".attach-name").textContent]),
    [["Document", "spec.pdf"], ["Link", "acme/shop#7"], ["Document", "Board.docx"]]);
  assert.equal(list.children[2].getAttribute("title"), "10 characters · Microsoft 365 label: General");
}

async function offerCases() {
  // A plan draft shows the drafter's offers to save what was attached as a knowledge topic:
  // the owner picks its sharing and saves it, sent again for the agent to read; or declines.
  const region = sandbox.el("div", { id: "plan-draft-offers", hidden: true });
  document.body.append(region);
  const offers = [
    { attachment: { source: "document", name: "notes.md", chars: 40, sha256: "a" }, topic: "notes" },
    { attachment: { source: "link", name: "acme/shop#7", chars: 120, sha256: "b" }, topic: "acme-shop-7" },
  ];
  sandbox.showPlanDraftOffers(offers, sentItems);
  assert.equal(region.hidden, false);
  const [first, second] = region.children;
  assert.equal(first.getAttribute("role"), "group");
  assert.equal($("#plan-draft-offer-0-h").textContent, "Save the document notes.md as knowledge topic notes?");
  assert.equal($("#plan-draft-offer-1-h").textContent, "Save the linked page acme/shop#7 as knowledge topic acme-shop-7?");
  assert.deepEqual(first.querySelector(".form-actions").children.map((b) => b.textContent), ["Decline", "Save as topic"]);
  // A refusal shows in the agent's words; then Save sends the one document again.
  const refusal = "a topic named notes exists: give it another name, or replace it";
  let answer = { status: 400, body: { error: refusal } };
  routes["POST /api/attachments/topic"] = () => answer;
  $("#plan-draft-offer-0-scope").value = "any";
  await fire($("#plan-draft-offer-0-save"), "click");
  assert.equal($("#plan-draft-offer-0-error").textContent, refusal);
  answer = { body: { topic: "notes", sharing: { scope: "any" } } };
  await fire($("#plan-draft-offer-0-save"), "click");
  assert.deepEqual(requests.splice(0).map((r) => r.body), [0, 1].map(() => ({
    attachments: { documents: [{ name: "notes.md", data: base64(markdown) }] }, topic: "notes", scope: "any",
  })));
  assert.equal($("#plan-draft-offer-0-status").textContent,
    "Saved as knowledge topic notes. The steps that name context=notes get it within its sharing.");
  assert.equal($("#plan-draft-offer-0-save"), null);
  // Declined, nothing is saved, and it says what that means for the plan.
  await fire($("#plan-draft-offer-1-decline"), "click");
  assert.match($("#plan-draft-offer-1-status").textContent, /^Not saved\. The steps that name context=acme-shop-7 won't get it/);
  assert.equal(second.querySelector("button"), null);
  assert.deepEqual(requests, []);
}

async function standinTryCases() {
  mount(index, "section", 'class="card" aria-labelledby="standin-h"');
  for (const id of ["standin-dialog", "standin-gap-dialog", "standin-grade-dialog"]) {
    mount(index, "dialog", `id="${id}"`);
  }
  vm.runInContext(read("standin.js"), sandbox, { filename: "standin.js" });
  sandbox.standinTryImages();
  const button = $("#standin-try-images-add");
  assert.equal(button.textContent, "+");
  assert.doesNotMatch(button.getAttribute("title"), /topic/i);
  const pop = $("#standin-try-images-add-menu");
  const names = () => pop.querySelectorAll(".menu-text").map((n) => n.querySelector("span").textContent);
  pop.showPopover();
  assert.deepEqual(names(), ["Image", "Document", "Link"], "Work IQ sign-in isn't known yet");
  await settle();
  assert.deepEqual(names(), ["Image", "Document", "Document from Microsoft 365", "Link"]);
  assert.equal(document.activeElement, pop.querySelector("[role=menuitem]"));
  pop.hidePopover();

  const form = $("#standin-try-form");
  const question = $("#standin-try-question");
  const alert = $("#standin-try-images-error");
  const list = $("#standin-try-images-attached");
  const big = Object.assign(new File("big.pdf", pdf), { size: 10 * 1024 * 1024 + 1 });
  await fire(form, "drop", { dataTransfer: { files: [big, new File("notes.md", markdown)] } });
  assert.equal(alert.textContent, `big.pdf is larger than 10 MB: ${DOCS}`);
  const docs = ["two", "three", "four", "five", "six"].map((name) => new File(`${name}.txt`, text));
  await fire(question, "paste", { clipboardData: { files: docs } });
  assert.equal(alert.textContent, "six.txt wasn't added: a message carries at most 5 documents.");
  assert.deepEqual(list.querySelectorAll(".attach-name").map((n) => n.textContent),
    ["notes.md", "two.txt", "three.txt", "four.txt", "five.txt"]);
  assert.deepEqual(posted(), [], "both refusals happen before sending");

  // Try it picks files on the stand-in's budget, not the composer's.
  routes["GET /api/attachments/m365?query=board&standin=true"] = routes["GET /api/attachments/m365?query=board"];
  const checkFile = "POST /api/attachments/m365?standin=true";
  let finishCheck;
  routes[checkFile] = () => new Promise((resolve) => { finishCheck = resolve; });
  await fire(list.children[4].querySelector("button"), "click");
  const pick = async (name) => {
    pop.showPopover();
    await fire(pop.querySelectorAll("[role=menuitem]")[names().indexOf(name)], "click");
    await settle();
  };
  await pick("Document from Microsoft 365");
  $("#standin-try-images-m365-query").value = "board";
  await fire($("#standin-try-images-pick-add"), "click");
  const choose = $("#standin-try-images-m365-results button");
  const checking = fire(choose, "click");
  await fire(question, "paste", { clipboardData: { files: [new File("fifth.txt", text)] } });
  finishCheck(routes["POST /api/attachments/m365"]());
  await checking;
  assert.equal($("#standin-try-images-pick-error").textContent, "A message carries at most 5 documents.");
  assert.equal(list.children.length, 5, "a concurrent paste took the last slot");
  assert.deepEqual(requests.filter((r) => r.path.startsWith("/api/attachments/m365")).map((r) => r.path),
    ["/api/attachments/m365?query=board&standin=true", "/api/attachments/m365?standin=true"]);
  await fire(list.children[4].querySelector("button"), "click");
  routes[checkFile] = routes["POST /api/attachments/m365"];
  await fire(choose, "click");
  await pick("Link");
  const link = "https://github.com/acme/shop/issues/7";
  $("#standin-try-images-link").value = link;
  await fire($("#standin-try-images-pick-add"), "click");
  const gif = Buffer.from("GIF89a");
  await fire(question, "paste", { clipboardData: { files: [new File("chart.gif", gif)] } });

  const asker = "asker@example.com";
  $("#standin-try-asker").value = asker;
  question.value = "What does this change?";
  routes["POST /api/standin/try"] = () => ({ body: {
    asker: { name: asker }, question: question.value, decision: "quiet", rule: 7,
    reasons: [], reason: "Off topic", note: "nothing is kept",
  } });
  await fire(form, "submit");
  assert.deepEqual(posted().filter((r) => r.path === "/api/standin/try").map((r) => r.body), [{
    asker, question: question.value,
    images: [{ name: "chart.gif", data: base64(gif) }],
    attachments: {
      documents: [{ name: "notes.md", data: base64(markdown) },
        ...docs.slice(0, 3).map(({ name }) => ({ name, data: base64(text) }))],
      m365: ["https://contoso.sharepoint.com/sites/Team/Shared%20Documents/Board.docx"],
      links: [link],
    },
  }]);
  assert.equal(sandbox.standinTryImages().attachments(), null, "a new question won't resend the files or link");
  const slow = new File("cancelled.md", markdown);
  let finishRead;
  slow.arrayBuffer = () => new Promise((resolve) => { finishRead = resolve; });
  const reading = fire(question, "paste", { clipboardData: { files: [slow, docs[0]] } });
  await settle();
  await fire($("#standin-dialog"), "close");
  finishRead(markdown);
  await reading;
  assert.equal(sandbox.standinTryImages().attachments(), null);
  assert.equal(sandbox.standinTryImages().payload().length, 0);
}

function wiringCases() {
  // The other boxes have the + menu and send what is attached; each sent message shows it.
  assert.match(take("composerImages"), /imageAttacher\("composer-images", \{ attach: true \}\)/);
  assert.match(take("planDraftImages"), /imageAttacher\("plan-draft-images", \{ attach: true \}\)/);
  assert.match(read("idea.js"), /imageAttacher\("idea-images", \{ attach: true \}\)/);
  const submit = take("submitComposer");
  assert.equal(submit.match(/\.\.\.withAttachments,/g).length, 2, "Ask an agent and Run task");
  assert.match(submit, /developSend\(text, images, attachments\)/);
  assert.match(take("submitPlanDraft"), /\.\.\.\(attachments \? \{ attachments \} : \{\}\)/);
  assert.match(take("submitPlanDraft"), /showPlanDraftOffers\(drafted\.offers \?\? \[\], attached\)/);
  assert.match(read("idea.js"), /\.\.\.\(attachments \? \{ attachments \} : \{\}\)/);
  assert.match(take("askTurnNode"), /attachmentShownList\(task\.attachments, "Attached to this question"\)/);
  assert.match(read("idea.js"), /attachmentShownList\(attached, "Attached to the problem"\)/);
  assert.ok(index.includes('<dd id="idea-attachments-shown" hidden></dd>'));
  assert.ok(index.includes('<div id="plan-draft-offers" class="draft-offers" role="region"'));
}

(async () => {
  await menuCases();
  await documentCases();
  await topicCases();
  await linkCases();
  await m365Cases();
  await runTaskCases();
  await planFileCases();
  await planModeCases();
  await developCases();
  shownCases();
  await offerCases();
  await standinTryCases();
  wiringCases();
  assert.deepEqual(toasts.filter((t) => t.startsWith("error")), []);
  console.log("ok: documents, knowledge topics and links with a message");
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
