// The same page reads the temporary profile's skills before and after a terminal save.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { loadApp, slice } = require("./app-loader.cjs");
const { document, Node, mount, $, fire } = require("./fake-page.cjs");

const [base, token, skills] = process.argv.slice(2);
assert.ok(base && token && skills, "usage: skills_read.test.cjs BASE_URL TOKEN SKILLS_DIR");
const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
mount(index, "section", 'class="runs-panel" aria-labelledby="kb-h"');
const reads = [];
const page = loadApp({
  document, Node, token, signIn: Promise.resolve(), authLost: false, state: {},
  fetch: (url, options) => {
    reads.push([url, options.cache]);
    return fetch(base + url, options);
  },
}, slice('$("#skills-box").addEventListener', '$("#kb-import-btn").addEventListener'));

async function run() {
  const list = $("#skill-list");
  const box = $("#skills-box");
  await page.liveSkills();
  assert.ok(list.children.length);
  assert.equal(list.querySelector('[data-skill="from-terminal"]'), null);

  fs.mkdirSync(skills, { recursive: true });
  const file = path.join(skills, "from-terminal.md");
  fs.writeFileSync(file, "---\ndescription: Check the build\n---\nBuild it.\n", { flag: "wx" });
  box.open = true;
  await fire(box, "toggle");
  const row = list.querySelector('[data-skill="from-terminal"]');
  assert.equal(row.querySelector(".task-title").textContent, "from-terminal");
  assert.match(row.textContent, /Check the build/);

  fs.writeFileSync(file, "---\ndescription: Check the tests too\n---\nRun them.\n");
  await page.liveSkills();
  assert.match(list.querySelector('[data-skill="from-terminal"]').textContent, /Check the tests too/);
  assert.deepEqual(reads, Array(3).fill(["/api/skills", undefined]));

  // The page's load is still waiting for another read, such as /api/state.
  box.open = false;
  await fire(box, "toggle");
  const load = page.beginLoad();
  await page.liveSkills();
  assert.equal(reads.length, 4);
  fs.writeFileSync(path.join(skills, "during-load.md"), "Saved during the load.", { flag: "wx" });
  box.open = true;
  await fire(box, "toggle");
  assert.ok(list.querySelector('[data-skill="during-load"]'), "opening Skills reads again during a load");
  await page.liveSkills();
  assert.equal(reads.length, 5, "the load's other parts share the new read");
  page.endLoad(load);
  console.log("ok: the same Skills list shows the terminal save on open and an edit on its next read");
}

run().catch((err) => { console.error(err); process.exitCode = 1; });
