"use strict";
const assert = require("node:assert/strict");
const { testNow } = require("../e2e/perf/clock.cjs");

const { $, document, requests, useVirtualClock } = require("./whole-page.cjs");
const nowMs = testNow();
const clock = useVirtualClock(nowMs);

// With `node --test` there is no agent argument. Let the same Rust harness start a
// fresh one for each scale and invoke the script with its address and token.
function runWithAgent(...cases) {
  const { execFileSync } = require("node:child_process");
  const { test } = require("node:test");
  for (const name of cases) {
    test(name, () => {
      const output = execFileSync("cargo", ["test", "--locked", "--test", "ui", "--", "--exact", name], {
        cwd: require("node:path").join(__dirname, ".."), encoding: "utf8",
      });
      assert.match(output, /test result: ok\. 1 passed/);
    });
  }
}

// Requests may finish in any order. Compare the full paths, including any queries and repeats.
function expectReads(sent, paths) {
  assert.deepEqual(sent.map((r) => `${r.method} ${r.path}`).sort(), paths.map((p) => `GET ${p}`).sort());
}

function checkFirstView(scale, { live = false } = {}) {
  expectReads(requests, [
    "/api/start", "/api/state", "/api/github", "/api/workiq", "/api/tracker", "/api/inbox/runs",
    "/api/lessons/pulls", "/api/workers", "/api/chat/conversations", "/api/develop/sessions", "/api/develop/waiting",
    "/api/private-chat",
  ]);
  const small = scale === "1";
  const list = $("#task-list");
  assert.deepEqual(list.querySelectorAll(".task-group-toggle").map((n) => n.textContent),
    small ? ["Needs you 7", "Ended 14"] : ["Needs you 48", "Ended 111", "Ended before today 90"]);
  assert.deepEqual(list.querySelectorAll("[data-key]").map((n) => n.dataset.key), small
    ? ["needs", "plan:366", "plan:361", "plan:341", "plan:335", "ended", "plan:355", "task:354", "plan:350", "task:349"]
    : ["needs", "plan:2701", "plan:2698", "plan:2692", "plan:2689", "ended", "plan:2709", "task:2708", "task:2707", "plan:2686"]);
  assert.equal(list.querySelectorAll("*").length, small ? 225 : 207, "Tasks elements");
  const elements = live ? (small ? 2029 : 2010) : (small ? 1686 : 1668);
  assert.equal(document.getElementsByTagName("*").length, elements, "first view elements");
}

module.exports = { clock, nowMs, checkFirstView, expectReads, runWithAgent };
