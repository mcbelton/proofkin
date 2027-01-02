// The page's live data (#2565 rules 5 and 11, #2619), on the test agent at 1440 px in the light
// theme (the live-data project): the feed, Tasks and the evidence runs change by themselves as
// the agent's stream brings news. Rule 5: Pause live updates holds them still, says how many
// updates wait, and Resume shows what waited (WCAG 2.2.2). Rule 11: each says how fresh it is;
// the stream lost, each says "Last seen …" under one "Reconnecting…" banner with the Lost
// contact status and nothing turns Failed; the agent back, the banner goes; and a hidden tab
// shown again, after the agent changed, reads the agent again. Both rules gate: a finding fails
// the test, naming the rule, check, element and measurement (ux/live-data.mjs says each check).
import { test, expect } from "../ux/fixtures.mjs";
import { describeFailures } from "../ux/run.mjs";
import { classify, describeNotFailing } from "../ux/rules.mjs";
import { checkPause, checkStale } from "../ux/live-data.mjs";
import { drawn, expectPlaceKept, look, openPlans, planTasks, readInTheMiddle, send, sendAndRead } from "../ux/tasks-place.mjs";

const SIZE = { width: 1440, height: 900 };
test.use({ viewport: SIZE });

/** Keeps a screenshot of the page, and fails on the gating findings in `findings`. */
async function judge(page, testInfo, screen, findings) {
  const theme = testInfo.project.use.colorScheme ?? "light";
  const where = `${screen} at ${SIZE.width} px, ${theme}`;
  await testInfo.attach(where, { body: await page.screenshot(), contentType: "image/png" });
  const found = findings.map((f) => ({ screen, width: SIZE.width, theme, ...f }));
  const sorted = classify(found, { screen, width: SIZE.width, theme });
  await testInfo.attach("ux-failures", { body: JSON.stringify(sorted.failing, null, 2), contentType: "application/json" });
  await testInfo.attach("ux-known", { body: JSON.stringify(sorted.known, null, 2), contentType: "application/json" });
  await testInfo.attach("ux-reported", { body: JSON.stringify(sorted.reported, null, 2), contentType: "application/json" });
  const notFailing = describeNotFailing(sorted, where);
  if (notFailing) console.log(notFailing);
  expect(sorted.failing, `${where}: ${sorted.failing.length} UX failure(s)\n${describeFailures(sorted.failing)}`).toEqual([]);
}

test("rule 5: Pause live updates holds the feed, Tasks and the evidence runs, says what waits, and Resume shows it", async ({ page, agent }, testInfo) => {
  await judge(page, testInfo, "Live data: Pause live updates", await checkPause(page, agent));
});

test("rule 11: the live parts say how fresh they are, and a lost stream shows Last seen and one Reconnecting… banner, never Failed", async ({ page, agent }, testInfo) => {
  await judge(page, testInfo, "Live data: stale and lost", await checkStale(page, agent));
});

// A minute as the live boss sends it (#5173): a step's progress each second, and every 17 s two
// state notices within 0.2 s, each read answering the progress sent so far. Only the plan that
// goes on is drawn again, and between the notices it says the progress that only its event brought.
test("a minute of a busy boss's updates makes no unchanged card again and keeps the reader's place", async ({ page, agent }) => {
  test.setTimeout(240000);
  const boss = await openPlans(page, agent);
  const was = await readInTheMiddle(page);
  const going = 51789;
  const lines = Array.from({ length: 60 }, (_, i) => planTasks(going, boss.now, `Editing file ${i + 1} of 60`)[1]);
  const card = page.locator(`#plan-${going}`);
  const reads = boss.reads;
  for (const [second, task] of lines.entries()) {
    boss.tasks = boss.tasks.map((t) => (t.id === task.id ? task : t));
    const before = boss.reads;
    await send(page, { type: "task", task });
    if (second % 17 === 0) {
      await page.evaluate(async () => {
        const notice = () => window.__liveStream.send({ type: "collection", collection: "state", changes: [] });
        notice();
        await new Promise((resolve) => { setTimeout(resolve, 200); });
        notice();
      });
    } else if (second % 17 === 8) {
      // Halfway between the notices: no state read brings it, only its event.
      await expect(card, `second ${second}: the card says its progress`).toContainText(task.progress.text);
      expect(boss.reads, `second ${second}: state reads since its event`).toBe(before);
    }
    await page.waitForTimeout(1000);
  }
  await drawn(page, "a minute of updates");
  await expect(card, "the last progress").toContainText(lines.at(-1).progress.text);
  const now = await look(page);
  console.log(`a minute: ${boss.reads - reads} state reads, cards made ${JSON.stringify(now.made)}, `
    + `the card in view moved ${now.offset - was.offset} px`);
  expect(boss.reads - reads, "the notices made the page read the state").toBeGreaterThanOrEqual(4);
  expectPlaceKept(was, now, "after a minute", [going]);
});

test("100 updates elsewhere keep the reader's focus, selection, open steps and inner scroll", async ({ page, agent }) => {
  test.setTimeout(240000);
  const boss = await openPlans(page, agent);
  const was = await readInTheMiddle(page);
  const going = 51789;
  const notice = { type: "collection", collection: "state", changes: [] };
  for (let i = 1; i <= 100; i += 1) {
    const next = planTasks(going, boss.now, `Update ${i} of 100`)[1];
    boss.tasks = boss.tasks.map((t) => (t.id === next.id ? next : t));
    // Three in four are a step's progress; the others, notices, with their parts or an older boss's.
    if (i % 4) await send(page, { type: "task", task: next });
    else await sendAndRead(page, boss, i % 8 ? notice : { ...notice, parts: [] });
  }
  await drawn(page, "100 updates");
  expectPlaceKept(was, await look(page), "after 100 updates", [going]);
});

test("a state notice shows what changed, with the parts it names and from an older boss without them", async ({ page, agent }) => {
  const boss = await openPlans(page, agent);
  const was = await readInTheMiddle(page);
  for (const [name, parts] of [["night-shift", undefined], ["day-shift", ["releases"]]]) {
    boss.fields = { releases: [{ folder: name, repo: `example/${name}`, stage: "checks", entered_ms: boss.now }] };
    await sendAndRead(page, boss, { type: "collection", collection: "state", changes: [], ...(parts ? { parts } : {}) });
    await expect(page.locator("#release-flow-list")).toContainText(name);
    expectPlaceKept(was, await look(page), `after ${name} came`);
  }
});
