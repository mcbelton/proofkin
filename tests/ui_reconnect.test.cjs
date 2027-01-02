const assert = require("node:assert/strict");
const vm = require("node:vm");
const { app, loadApp, slice } = require("./app-loader.cjs");

const liveUpdates = slice("// ---------- live updates ----------", "// ---------- wiring ----------");
const eol = String.fromCharCode(10);
const bindReload = app.split(eol).find((line) => line.includes('$("#update-reload").addEventListener('));
const loaded = "0.43.0";
const updated = "0.45.0";

// Run the actual state refresh on the initial EventSource open and on its open after restart.
async function page({ message = "", composer = "", fields = [], dialogOpen = false, drafts = [] } = {}) {
  const banner = { hidden: true, parent: "page" };
  const notice = { textContent: "" };
  const button = { addEventListener(type, fn) { assert.equal(type, "click"); this.click = fn; } };
  const chatInput = { value: message };
  const composerInput = { value: composer };
  const chat = { active: "all", drafts: new Map(drafts) };
  const seen = { reloads: 0, renders: 0, calls: [], confirmations: [], confirmed: false };
  let running = loaded;
  let source;
  let onClose;
  const dialog = {
    contains: (node) => node.parent === "dialog",
    prepend(node) { node.parent = "dialog"; },
    addEventListener(type, fn) { assert.equal(type, "close"); onClose = fn; },
    close() { dialogOpen = false; onClose(); },
  };
  const nodes = {
    'meta[name="proofkin-version"]': { content: loaded },
    "#chat-input": chatInput, "#composer-input": composerInput,
    "#update-banner": banner, "#update-message": notice, "#update-reload": button,
    ".topbar": { before(node) { node.parent = "page"; } },
  };
  const noop = () => {};
  const context = Object.assign(loadApp({}), {
    $: (selector) => nodes[selector],
    document: {
      activeElement: { closest: () => dialogOpen ? dialog : null },
      querySelectorAll(selector) {
        assert.ok(selector.includes("dialog[open]"));
        return dialogOpen ? fields : [];
      },
    },
    authLost: false, token: "test-session", chat, state: {},
    EventSource: class {
      static CLOSED = 2;
      constructor() { source = this; }
      addEventListener() {}
      close() {}
    },
    // The stream's open and silence watches don't fire here (tests/stream_delay.test.cjs).
    setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0, clearInterval() {},
    location: { reload() { seen.reloads++; } },
    confirmDialog: async (options) => { seen.confirmations.push(options); return seen.confirmed; },
    api: async (path, options) => {
      assert.equal(path, "/api/state");
      seen.calls.push(options?.cache);
      return { me: { version: running } };
    },
    renderMe: () => seen.renders++,
    renderPlanDraftModels: noop, renderPeers: noop, renderFeed: noop, renderTasks: noop,
    renderTaskOptions: noop, redrawChats: noop,
    // The chat's Ask conversation and kept conversations (tests/chat_conversations.test.cjs and
    // tests/chat_workiq.test.cjs), the private chat and the skills aren't on this page.
    syncAskTurns: noop, loadChats: noop, loadChatSettings: noop, catchUpPrivateChat: noop, loadSkills: async () => {},
    renderApprovals: noop, loadAudit: noop, loadRuns: noop, loadOps: noop, loadSchedules: noop, liveScheduleSettings: noop,
    loadAutoResume: noop, loadDelegateSetting: noop, loadMergeSetting: noop, loadMergeQueueSetting: noop,
    loadMergeFreezeSetting: noop, loadLessonsPulls: noop, loadDepsPulls: noop, loadCancelCiSetting: noop,
    loadChecksSetting: noop, loadUpgradeSettings: noop,
    loadKeepAwake: noop, loadAgentLimits: noop, loadPeerReviews: noop, loadTools: noop, loadWorkers: noop, loadConnect: noop, loadFactory: noop,
    loadInvites: noop, toast: assert.fail,
  });
  vm.runInContext([liveUpdates, bindReload, "connectEvents();"].join(eol), context);
  const reopen = async (version) => {
    running = version;
    source.onopen();
    await new Promise((resolve) => setImmediate(resolve));
  };
  await reopen(loaded);
  assert.equal(seen.renders, 1);
  assert.equal(seen.reloads, 0);
  assert.equal(banner.hidden, true);
  return { reopen, seen, banner, notice, button, chatInput, composerInput, dialog };
}

async function differentVersion() {
  // A checkbox's value, a closed dialog's old plan and the active draft's old copy are not drafts.
  for (const options of [
    { fields: [{ type: "checkbox", value: "on" }], dialogOpen: true },
    { fields: [{ type: "textarea", value: "previous plan" }], drafts: [["all", "previous message"]] },
  ]) {
    const tab = await page(options);
    await tab.reopen(updated);
    assert.equal(tab.seen.reloads, 1, "a clean tab reloads on reconnect");
    assert.equal(tab.banner.hidden, true);
    assert.equal(tab.seen.renders, 1, "do not render new state in a tab about to reload");
    assert.deepEqual(tab.seen.calls, ["no-store", "no-store"]);
  }

  for (const options of [
    { message: "draft message" },
    { composer: "draft plan in the composer" },
    { fields: [{ type: "textarea", value: "unsaved plan in the editor" }], dialogOpen: true },
    { fields: [{ type: "text", value: "unsaved dialog input" }], dialogOpen: true },
    { drafts: [["ask", "draft in a different conversation"]] },
  ]) {
    const tab = await page(options);
    await tab.reopen(updated);
    assert.equal(tab.seen.reloads, 0, "draft text prevents automatic reload");
    assert.equal(tab.banner.hidden, false);
    assert.equal(tab.notice.textContent, `Proofkin was updated to v${updated}. Reload to use it.`);
    assert.equal(tab.chatInput.value, options.message ?? "");
    assert.equal(tab.composerInput.value, options.composer ?? "");
    assert.equal(tab.seen.renders, 2, "keep the tab usable until it reloads");
    if (options.dialogOpen) assert.equal(tab.banner.parent, "dialog");
    await tab.button.click();
    assert.equal(tab.seen.reloads, 0, "Cancel keeps the draft");
    assert.equal(tab.seen.confirmations.length, 1);
    if (options.dialogOpen) {
      tab.dialog.close();
      assert.equal(tab.banner.parent, "page");
    }
    tab.seen.confirmed = true;
    await tab.button.click();
    assert.equal(tab.seen.reloads, 1, "Reload works when chosen");
  }
}

async function sameVersion() {
  for (const message of ["", "draft message"]) {
    const tab = await page({ message });
    await tab.reopen(loaded);
    assert.equal(tab.seen.reloads, 0);
    assert.equal(tab.banner.hidden, true);
    assert.deepEqual(tab.seen.calls, ["no-store", "no-store"], "a same-version restart still reads the state");
    assert.equal(tab.seen.renders, 1, "what it says the same isn't drawn again (#5173)");
    assert.equal(tab.chatInput.value, message);
  }

  // If the agent rolls back to the version this page already uses, remove the old notice.
  const tab = await page({ message: "draft across two restarts" });
  await tab.reopen(updated);
  assert.equal(tab.banner.hidden, false);
  await tab.reopen(loaded);
  assert.equal(tab.banner.hidden, true);
  assert.equal(tab.seen.reloads, 0);
  assert.equal(tab.chatInput.value, "draft across two restarts");
}

const run = { "different-version": differentVersion, "same-version": sameVersion }[process.argv[3]];
run().then(
  () => console.log(`ok: UI reconnect on ${process.argv[3]}`),
  (err) => {
    console.error(err);
    process.exitCode = 1;
  },
);
