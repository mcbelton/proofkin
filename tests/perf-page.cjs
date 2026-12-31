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
    "/api/workers", "/api/chat/conversations", "/api/develop/sessions", "/api/develop/waiting", "/api/private-chat",
  ]);
  const small = scale === "1";
  const list = $("#task-list");
  assert.deepEqual(list.querySelectorAll(".task-group-toggle").map((n) => n.textContent), small
    ? ["Needs you 7", "Done 10", "Cancelled 4"]
    : ["Needs you 48", "Done 12", "Cancelled 9", "Ended before today 45 done, 45 cancelled"]);
  assert.deepEqual(list.querySelectorAll("[data-key]").map((n) => n.dataset.key), small
    ? [
      "needs", "plan:366", "plan:361", "plan:341", "plan:335",
      "done", "task:354", "plan:350", "task:349", "task:348",
      "cancelled", "plan:355", "plan:311", "plan:302", "task:301",
    ]
    : [
      "needs", "plan:2701", "plan:2698", "plan:2692", "plan:2689",
      "done", "plan:2709", "task:2708", "task:2707", "plan:2686",
      "cancelled", "plan:2677", "plan:2667", "plan:2661", "task:2659", "ended-earlier",
    ]);
  assert.equal(list.querySelectorAll("*").length, small ? 313 : 328, "Tasks elements");
  const elements = live ? (small ? 2152 : 2166) : (small ? 1809 : 1824);
  assert.equal(document.getElementsByTagName("*").length, elements, "first view elements");
}

module.exports = { clock, nowMs, checkFirstView, expectReads, runWithAgent };
