// The UX check's self-test: each check catches a small page with its fault, names the element
// and what it measured, and leaves the same page without the fault alone. It needs no agent.
import { test, expect } from "@playwright/test";
import { fileURLToPath } from "node:url";
import { uxFailures, focusFailures } from "../ux/run.mjs";
import { PHONE_WIDTH, classify, describeNotFailing, ruleOf } from "../ux/rules.mjs";
import { machineReadings } from "../ux/readings.mjs";
import { aboutLayout, sessionRow } from "../ux/develop.mjs";
import { branchRow, tableHeaders } from "../ux/documents.mjs";
import { graphFit } from "../ux/plan-graph.mjs";
import { tableFit } from "../ux/plan-table.mjs";
import { planEditorFooter } from "../ux/plan-editor.mjs";
import { standinLayout } from "../ux/standin.mjs";
import { boardItemsFlow } from "../ux/board-items.mjs";
import { cspFailures, hiddenMarker, outboundFailures, watchOutbound } from "../ux/untrusted.mjs";
import { CHANGED_WORDS, staleShown, watchStale } from "../ux/stale-approvals.mjs";
import { PARTS, PAUSE_NAME, liveView, pauseFindings, staleFindings, waitingCount } from "../ux/live-data.mjs";
import { PageErrors } from "../ux/page-errors.mjs";

test.use({ viewport: { width: 1024, height: 768 } });

/** The failures on a page made of `body`, by check. */
async function found(page, body) {
  await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
    <style>body { font: 16px/1.4 sans-serif; margin: 8px; }</style></head><body><main>${body}</main></body></html>`);
  const { failures } = await uxFailures(page, { root: "body" });
  return failures;
}

const only = (failures, check) => failures.filter((f) => f.check === check);

test.describe("overflow", () => {
  test("catches an element that spills past its container, and names both", async ({ page }) => {
    const failures = only(await found(page, `<div id="box" style="width: 100px">
      <span id="wide" style="display: inline-block; width: 180px">wide</span></div>`), "overflow");
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toContain("span#wide");
    expect(failures[0].measurement).toContain("spills 80 px past the 100 px width of its container div#box");
  });

  test("catches text that is cut off", async ({ page }) => {
    const failures = only(await found(page, `<p id="cut" style="width: 60px; overflow: hidden; white-space: nowrap">
      Provider and its accounts</p>`), "overflow");
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toContain("p#cut");
    expect(failures[0].measurement).toMatch(/^its text is cut off: \d+(\.\d)? px past its 60 px width$/);
  });

  test("catches an element past the window", async ({ page }) => {
    const failures = only(await found(page, `<div id="past" style="width: 1400px">a wide row</div>`), "overflow");
    expect(failures.some((f) => f.element.includes("div#past") && /goes past the \d+ px wide window: from 8 px to 1408 px/.test(f.measurement))).toBe(true);
  });

  test("leaves alone what a scrolling container lets you scroll to", async ({ page }) => {
    const failures = await found(page, `<div role="region" style="width: 100px; overflow: auto" tabindex="0" aria-label="Wide table">
      <div style="width: 300px">wide content</div></div>`);
    expect(only(failures, "overflow")).toEqual([]);
  });
});

test.describe("alignment", () => {
  test("catches a button that lines up with a field's label, not the field", async ({ page }) => {
    const failures = only(await found(page, `<div style="display: flex; gap: 8px; align-items: flex-start">
      <div><label for="s" style="display: block">Session</label><select id="s"><option>Passkey sign-in</option></select></div>
      <button id="new" type="button">New session</button></div>`), "alignment");
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toContain('button#new "New session"');
    expect(failures[0].measurement).toMatch(/shares neither a top nor a baseline: tops [\d.]+ px and [\d.]+ px/);
  });

  test("leaves a row whose controls share their bottom and baseline alone", async ({ page }) => {
    const failures = await found(page, `<div style="display: flex; gap: 8px; align-items: flex-end">
      <div><label for="s" style="display: block">Session</label><select id="s"><option>Passkey sign-in</option></select></div>
      <button type="button">New session</button></div>`);
    expect(only(failures, "alignment")).toEqual([]);
  });
});

test.describe("text size", () => {
  test("catches text under 12 px", async ({ page }) => {
    const failures = only(await found(page, `<p id="tiny" style="font-size: 11px">Tiny words</p>`), "text-size");
    expect(failures).toEqual([{ check: "text-size", element: 'p#tiny "Tiny words"', measurement: "11 px, under 12 px" }]);
  });

  test("catches 11 px SVG text drawn at 0.6×", async ({ page }) => {
    const failures = only(await found(page, `<svg viewBox="0 0 1000 300" width="600" height="180" role="img" aria-label="Plan">
      <text id="step" x="10" y="40" font-size="11">wire-passkey-sign-in</text></svg>`), "text-size");
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toContain("text#step");
    expect(failures[0].measurement).toBe("11 px drawn at 0.60× is 6.6 px, under 12 px");
  });

  test("leaves 12 px text alone", async ({ page }) => {
    expect(only(await found(page, `<p style="font-size: 12px">Small but readable</p>`), "text-size")).toEqual([]);
  });
});

test.describe("word breaks", () => {
  test("catches a step name wrapping at its hyphen", async ({ page }) => {
    const failures = only(await found(page, `<p id="name" style="width: 90px">wire-passkey-sign-in</p>`), "word-break");
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toContain("p#name");
    expect(failures[0].measurement).toMatch(/^"wire-passkey-sign-in" breaks inside the word, across \d lines: "wire-/);
  });

  test("catches a word broken anywhere", async ({ page }) => {
    const failures = only(await found(page, `<p id="avail" style="width: 50px; overflow-wrap: anywhere">available</p>`), "word-break");
    expect(failures).toHaveLength(1);
    expect(failures[0].measurement).toContain('"available" breaks inside the word');
  });

  test("leaves lines that break between words alone", async ({ page }) => {
    expect(only(await found(page, `<p style="width: 120px">words that wrap between them</p>`), "word-break")).toEqual([]);
  });
});

test.describe("accessibility", () => {
  test("catches a serious issue axe finds", async ({ page }) => {
    const failures = only(await found(page, `<button id="nameless" type="button"></button>`), "axe");
    expect(failures.some((f) => f.element === "#nameless" && f.measurement.startsWith("button-name (critical)"))).toBe(true);
  });

  test("catches a serious one too, not only a critical one: text too faint to read", async ({ page }) => {
    const failures = only(await found(page, `<p id="faint" style="color: #c8c8c8; background: #fff">Hard to read</p>`), "axe");
    expect(failures.some((f) => f.element === "#faint" && f.measurement.startsWith("color-contrast (serious)"))).toBe(true);
  });

  test("runs WCAG 2.2 AA's and best practice's rules too, as rule 1", async ({ page }) => {
    const failures = only(await found(page, `<div id="jumps" tabindex="1">First in the tab order</div>
      <button id="nameless" type="button"></button>`), "axe");
    const jumps = failures.find((f) => f.element === "#jumps");
    expect(jumps?.measurement).toMatch(/^tabindex \(serious\)/);
    expect(jumps?.rule).toBe(1);
    expect(failures.find((f) => f.element === "#nameless")?.rule).toBeUndefined();
  });
});

test.describe("target size (rule 2)", () => {
  /** Two 16 px icon buttons in a row, the second with `style` (CSS). */
  const icons = (style) => `<div style="display: flex">
    <button type="button" id="pin" aria-label="Pin" style="width: 16px; height: 16px; padding: 0"></button>
    <button type="button" id="forget" aria-label="Forget" style="width: 16px; height: 16px; padding: 0; ${style}"></button></div>`;

  test("catches two 16 px buttons 4 px apart, each reaching the other's circle", async ({ page }) => {
    const failures = only(await found(page, icons("margin-left: 4px")), "target-size");
    expect(failures.map((f) => f.element)).toEqual(['button#pin "Pin"', 'button#forget "Forget"']);
    expect(failures[0].rule).toBe(2);
    expect(failures[0].measurement).toBe('16 × 16 px, under 24 × 24 px, and its 24 px circle reaches the 24 px circle of button#forget "Forget" (20 px between their centers)');
  });

  test("catches a 16 px button against a bigger one", async ({ page }) => {
    const failures = only(await found(page, `<div style="display: flex">
      <button type="button" id="pin" aria-label="Pin" style="width: 16px; height: 16px; padding: 0"></button>
      <button type="button" id="save" style="height: 32px; margin-left: 2px">Save</button></div>`), "target-size");
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe('button#pin "Pin"');
    expect(failures[0].measurement).toMatch(/^16 × 16 px, under 24 × 24 px, and its 24 px circle reaches button#save "Save"/);
  });

  test("leaves 16 px buttons spaced 16 px apart alone, and 24 px ones side by side", async ({ page }) => {
    expect(only(await found(page, icons("margin-left: 16px")), "target-size")).toEqual([]);
    expect(only(await found(page, `<div style="display: flex">
      <button type="button" aria-label="Pin" style="width: 24px; height: 24px; padding: 0"></button>
      <button type="button" aria-label="Forget" style="width: 24px; height: 24px; padding: 0"></button></div>`), "target-size")).toEqual([]);
  });

  test("counts a checkbox with the label it sits in, as a chip", async ({ page }) => {
    const chip = (name) => `<label style="display: inline-flex; align-items: center; gap: 4px; min-height: 28px; padding: 0 8px; border: 1px solid">
      <input type="checkbox" style="width: 16px; height: 16px; margin: 0"> ${name}</label>`;
    expect(only(await found(page, `<div style="display: flex">${chip("Pinned")}${chip("Forgotten")}</div>`), "target-size")).toEqual([]);
  });

  test("leaves links in a sentence alone", async ({ page }) => {
    expect(only(await found(page, `<p>Read <a href="#guide">the guide</a> first, or <a href="#faq">the FAQ</a>.</p>`), "target-size")).toEqual([]);
  });
});

test.describe("status vocabulary (rule 7)", () => {
  /** A page whose set has Failed (✕), Running (▸) and Done (✓), drawn as ui/app.css draws
   * them, and the chips `chips` ({ key, word, icon, style }). */
  async function chips(page, list) {
    const chip = ({ key, word, icon, style = "" }) => `<span class="status ${key}" data-status="${key}" style="${style}">`
      + `<span class="status-icon" data-glyph="${icon}" aria-hidden="true"></span>${word}</span> `;
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 16px/1.4 sans-serif; margin: 8px; }
        .status { display: inline-flex; gap: 5px; padding: 1px 8px; }
        .status-icon::before { content: attr(data-glyph) / ""; }
        .status.failed { color: #a00; } .status.running { color: #005; } .status.done { color: #060; }</style>
      <script>function statusSet() { return [
        { key: "failed", word: "Failed", glyph: "✕" }, { key: "running", word: "Running", glyph: "▸" },
        { key: "done", word: "Done", glyph: "✓" },
      ]; }</script></head><body><main>${list.map(chip).join("")}</main></body></html>`);
    const { failures } = await uxFailures(page, { root: "body" });
    return failures.filter((f) => f.rule === 7);
  }

  test("passes chips that each say their status's word and draw its icon", async ({ page }) => {
    expect(await chips(page, [
      { key: "failed", word: "Failed", icon: "✕" }, { key: "running", word: "Running", icon: "▸" },
      { key: "done", word: "Done", icon: "✓" }, { key: "done", word: "Done", icon: "✓" },
    ])).toEqual([]);
  });

  test("catches a status the set doesn't have, a synonym, a wrong icon and an icon two words share", async ({ page }) => {
    const failures = await chips(page, [
      { key: "passed", word: "Passed", icon: "✓" },
      { key: "done", word: "Finished", icon: "✓" },
      { key: "running", word: "Running", icon: "✕" },
      { key: "failed", word: "Failed", icon: "✕" },
    ]);
    expect(failures.map((f) => f.check).sort()).toEqual(["status-icon", "status-shared", "status-unknown", "status-word"]);
    expect(failures.find((f) => f.check === "status-unknown").measurement).toContain('data-status "passed" isn');
    expect(failures.find((f) => f.check === "status-word").measurement).toBe('says "Finished", not "Done"');
    expect(failures.find((f) => f.check === "status-icon").measurement).toBe('draws "✕", not Running\'s "▸"');
    expect(failures.find((f) => f.check === "status-shared").measurement).toBe('Failed and Running both draw "✕"');
  });

  test("catches one word drawn in two colors on one screen", async ({ page }) => {
    const failures = await chips(page, [
      { key: "done", word: "Done", icon: "✓" }, { key: "done", word: "Done", icon: "✓", style: "color: #a00" },
    ]);
    expect(failures).toHaveLength(1);
    expect(failures[0]).toMatchObject({ check: "status-look", rule: 7 });
    expect(failures[0].measurement).toMatch(/^Done is drawn with 2 colors on this screen: /);
  });
});

test.describe("live data (rules 5 and 11)", () => {
  const LIVE_NOW = "Live · updated just now";
  const part = (stamp, { list = "One Two", cards = 2, failed = 0 } = {}) => ({ list, cards, failed, stamp });
  /** A view as liveView reads it: every part with `stamp`, unless `parts` says otherwise. */
  const viewOf = ({ pressed = "false", waiting = null, stamp = LIVE_NOW, parts = {}, banners = [] } = {}) => ({
    control: { pressed, waiting },
    parts: { feed: part(stamp), Tasks: part(stamp), "evidence runs": part(stamp), ...parts },
    banners,
  });
  const BANNER = {
    element: "div#live-banner.live-banner", statuses: ["lost_contact"],
    text: "Lost contact Reconnecting… What the page shows is from 12:00, and updates once the agent answers again.",
  };
  const checks = (findings) => findings.map((f) => `${f.check} ${f.element}`).sort();

  test("reads the pause, each part's stamp, cards and Failed chips, and a banner once with its parts", async ({ page }) => {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body><main>
      <button aria-pressed="true" aria-describedby="waiting">Pause live updates</button>
      <span id="waiting">Paused · 3 updates waiting</span>
      <p id="feed-live">Paused · 1 update waiting</p>
      <div id="feed"><div>One</div> <div>Two <span class="status failed" data-status="failed">Failed</span></div></div>
      <p id="tasks-live" hidden>Live · updated just now</p><ol id="task-list"></ol>
      <div class="live-banner" id="live-banner"><span class="status lost_contact" data-status="lost_contact">Lost contact</span>
        <span class="live-banner-text">Reconnecting… What the page shows is from 12:00.</span></div>
      <div class="other-banner" hidden>Reconnecting…</div>
    </main></body></html>`);
    const read = await page.evaluate(liveView, { parts: PARTS, name: PAUSE_NAME });
    expect(read.control).toEqual({ pressed: "true", waiting: "Paused · 3 updates waiting" });
    expect(read.parts.feed).toEqual({ list: "One Two Failed", cards: 2, failed: 1, stamp: "Paused · 1 update waiting" });
    expect(read.parts.Tasks).toEqual({ list: "", cards: 0, failed: 0, stamp: null });
    expect(read.parts["evidence runs"]).toEqual({ list: null, cards: 0, failed: 0, stamp: null });
    expect(read.banners).toEqual([{
      element: "div#live-banner.live-banner", statuses: ["lost_contact"],
      text: "Lost contact Reconnecting… What the page shows is from 12:00.",
    }]);
    expect(waitingCount("Paused · no updates waiting")).toBe(0);
    expect(waitingCount("Paused · 12 updates waiting")).toBe(12);
    expect(waitingCount(LIVE_NOW)).toBeNull();
  });

  const pause = {
    start: viewOf(),
    pressed: viewOf({ pressed: "true", waiting: "Paused · no updates waiting", stamp: "Paused · no updates waiting" }),
    held: viewOf({ pressed: "true", waiting: "Paused · 2 updates waiting", stamp: "Paused · 1 update waiting" }),
    resumed: viewOf({ parts: { feed: part(LIVE_NOW, { list: "One Two A message that waited", cards: 3 }) } }),
    runsReadPaused: 0, runsReadResumed: 1, sent: { count: 2, feedText: "A message that waited" },
  };

  test("rule 5 passes a pause that holds every part, counts what waits and shows it on Resume", () => {
    expect(pauseFindings(pause)).toEqual([]);
  });

  test("rule 5 catches a page with no pause, or one that isn't pressed", () => {
    expect(pauseFindings({ start: { ...viewOf(), control: null } })).toMatchObject([
      { check: "pause-control", rule: 5, element: 'button "Pause live updates"' },
    ]);
    expect(checks(pauseFindings({ ...pause, pressed: viewOf({ pressed: "false" }) }))).toEqual([
      'pause-control button "Pause live updates"', 'paused-count button "Pause live updates"',
    ]);
  });

  test("rule 5 catches a part that moved or was read while paused, and a count short of what came", () => {
    const findings = pauseFindings({
      ...pause,
      held: viewOf({
        pressed: "true", waiting: "Paused · 1 update waiting", stamp: "Paused · 1 update waiting",
        parts: { Tasks: part("Live · updated just now", { list: "One Two running 5s" }) },
      }),
      runsReadPaused: 1,
    });
    expect(checks(findings)).toEqual([
      "moved-while-paused #runs-list", "moved-while-paused #task-list", "paused-count #tasks-live",
      'paused-count button "Pause live updates"',
    ]);
    expect(findings.find((f) => f.element === "#task-list").measurement)
      .toBe('the Tasks changed while paused: "One Two" became "One Two running 5s"');
  });

  test("rule 5 catches a Resume that leaves the page paused or doesn't show what waited", () => {
    const findings = pauseFindings({
      ...pause,
      resumed: viewOf({ pressed: "true", waiting: "Paused · 2 updates waiting", parts: { feed: part("Paused · 1 update waiting") } }),
      runsReadResumed: 0,
    });
    expect(checks(findings)).toEqual([
      "resume #feed", "resume #feed-live", "resume #runs-list", 'resume button "Pause live updates"',
      'resume button "Pause live updates"',
    ]);
  });

  const stale = {
    live: viewOf(),
    lost: viewOf({ stamp: "Last seen 12:00", banners: [BANNER] }),
    back: viewOf(),
    stale: viewOf({ stamp: "Live · updated 12:00" }),
    returned: viewOf(),
    refetched: true,
  };

  test("rule 11 passes stamps that say how fresh each part is, Last seen under one Reconnecting… banner, and its end", () => {
    expect(staleFindings(stale)).toEqual([]);
  });

  test("rule 11 catches lost contact shown as Failed, two banners, a missing Last seen and cards that went", () => {
    const failedBanner = { element: "div.toast-banner", statuses: ["failed"], text: "Failed Reconnecting…" };
    const findings = staleFindings({
      ...stale,
      lost: viewOf({
        stamp: "Last seen 12:00", banners: [BANNER, failedBanner],
        parts: {
          feed: part(LIVE_NOW),
          Tasks: part("Last seen 12:00", { cards: 1 }),
          "evidence runs": part("Last seen 12:00", { failed: 1 }),
        },
      }),
    });
    expect(checks(findings)).toEqual([
      "last-seen #feed-live", "last-seen #task-list", "lost-as-failed #runs-list", "lost-as-failed div.toast-banner",
      "lost-banner div.toast-banner", "lost-banner div.toast-banner",
    ]);
    expect(findings.every((f) => f.rule === 11)).toBe(true);
    expect(staleFindings({ ...stale, lost: viewOf({ stamp: "Last seen 12:00" }) })).toMatchObject([
      { check: "lost-banner", element: "the page", measurement: "the stream lost, no banner says Reconnecting…" },
    ]);
  });

  test("rule 11 catches a banner that stays, a stale just now and a hidden tab that doesn't read again", () => {
    const findings = staleFindings({
      ...stale,
      live: viewOf({ parts: { Tasks: part(null) } }),
      back: viewOf({ banners: [BANNER], parts: { feed: part("Last seen 12:00") } }),
      stale: viewOf({ parts: { "evidence runs": part(LIVE_NOW) }, stamp: "Live · updated 12:00" }),
      returned: viewOf({ parts: { Tasks: part("Live · updated 12:00") } }),
      refetched: false,
    });
    expect(checks(findings)).toEqual([
      "banner-stays #feed-live", "banner-stays div#live-banner.live-banner", "hidden-return #tasks-live",
      "hidden-return the page", "live-stamp #runs-live", "live-stamp #tasks-live",
    ]);
  });
});

test.describe("focus not obscured (rule 3)", () => {
  /** A pane 200 px tall that scrolls under its sticky footer (60 px), with `css` of its own, a
   * field at its top and one under the footer. */
  async function pane(page, css = "") {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 16px/1.4 sans-serif; margin: 8px; } input { display: block; box-sizing: border-box; height: 30px; }</style></head><body><main>
      <div id="pane" style="height: 200px; overflow: auto; ${css}">
        <input id="first" aria-label="First">
        <div style="height: 120px"></div>
        <input id="under" aria-label="Under the footer">
        <div style="height: 300px"></div>
        <div style="position: sticky; bottom: 0; height: 60px; background: #fff"><button type="button" id="save">Save</button></div>
      </div></main></body></html>`);
    return focusFailures(page, { root: "body" });
  }

  test("catches a field hidden whole under a sticky footer when it takes the focus", async ({ page }) => {
    const failures = await pane(page);
    expect(failures).toHaveLength(1);
    expect(failures[0]).toMatchObject({ check: "focus-obscured", rule: 3, element: 'input#under "Under the footer"' });
    expect(failures[0].measurement).toMatch(/^focused, it is hidden whole under div "Save" in #pane: its [\d.]+ × 30 px box at/);
  });

  test("leaves it alone when the pane's scroll padding keeps it above the footer, and puts focus and scroll back", async ({ page }) => {
    expect(await pane(page, "scroll-padding-bottom: 64px")).toEqual([]);
    expect(await page.evaluate(() => [document.querySelector("#pane").scrollTop, document.activeElement === document.body])).toEqual([0, true]);
  });

  test("leaves alone a control laid out beside the scroller it sits in, as the Inbox's reading pane is", async ({ page }) => {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 16px/1.4 sans-serif; margin: 8px; }</style></head><body><main>
      <div style="position: relative; height: 200px">
        <div id="rows" style="width: 40%; height: 100%; overflow-y: auto">
          <button type="button" id="row">Row</button>
          <div style="height: 400px"></div>
          <div style="position: absolute; top: 0; right: 0; width: 55%"><button type="button" id="read">Read</button></div>
        </div>
      </div></main></body></html>`);
    expect(await focusFailures(page, { root: "body" })).toEqual([]);
  });

  test("fails a control out of view only when each move to it leaves it so, not when the page moved once on its own", async ({ page }) => {
    /** A page whose #late, as it takes the focus, has 1200 px drawn above it a moment later:
     * the first time only, or `every` time. */
    async function moving(every) {
      await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
        <style>body { font: 16px/1.4 sans-serif; margin: 8px; overflow-anchor: none; }</style></head><body><main>
        <div id="above"></div>
        <button type="button" id="first">First</button>
        <div style="height: 1200px"></div>
        <button type="button" id="late">Late</button>
        <div style="height: 1200px"></div></main></body></html>`);
      await page.evaluate((each) => {
        const above = document.querySelector("#above");
        let moved = false;
        document.querySelector("#late").addEventListener("focus", () => {
          if (moved && !each) return;
          moved = true;
          setTimeout(() => { above.style.height = `${above.offsetHeight + 1200}px`; }, 0);
        });
      }, every);
      return focusFailures(page, { root: "body" });
    }
    expect(await moving(false)).toEqual([]);
    const failures = await moving(true);
    expect(failures).toHaveLength(1);
    expect(failures[0]).toMatchObject({ check: "focus-obscured", rule: 3, element: 'button#late "Late"' });
    expect(failures[0].measurement).toMatch(/^focused, it is out of view: /);
  });
});

test.describe("rules: what fails, what is known and what only reports", () => {
  const where = { screen: "Tasks", width: 390, theme: "light" };
  const finding = (f = {}) => ({
    screen: "Tasks", width: 390, theme: "light", check: "target-size", rule: 2,
    element: 'button#pin "Pin"', measurement: "16 × 16 px", ...f,
  });
  const pin = { name: "Pin is 16 px", rule: 2, screen: "Tasks", check: "target-size", element: "button#pin" };

  test("a finding of a check from before #2565 is rule 15's at 390 px, and no rule's wider", () => {
    expect(ruleOf({ check: "overflow" }, PHONE_WIDTH)).toBe(15);
    expect(ruleOf({ check: "overflow" }, 1024)).toBeNull();
    expect(ruleOf({ check: "target-size", rule: 2 }, PHONE_WIDTH)).toBe(2);
  });

  test("a known finding doesn't fail, and is printed by rule and screen with its name", () => {
    const sorted = classify([finding(), finding({ element: 'button#forget "Forget"' })], where, { known: [pin] });
    expect(sorted.failing.map((f) => f.element)).toEqual(['button#forget "Forget"']);
    expect(describeNotFailing(sorted, "Tasks at 390 px, light")).toBe(
      'known finding, rule 2, Tasks at 390 px, light: Pin is 16 px. target-size: button#pin "Pin": 16 × 16 px',
    );
  });

  test("the same finding on another screen, width or rule still fails", () => {
    for (const f of [finding({ screen: "Inbox" }), finding({ rule: 3 }), finding({ width: 1024 })]) {
      const sorted = classify([f], { screen: f.screen, width: f.width, theme: f.theme }, { known: [{ ...pin, widths: [PHONE_WIDTH] }] });
      expect(sorted.failing).toEqual([f]);
    }
  });

  test("a report-only rule's finding never fails, and is printed by its rule", () => {
    const rules = { 2: { title: "Targets", mode: "gate" }, 5: { title: "A report-only rule", mode: "report" } };
    const sorted = classify([finding({ rule: 5, check: "rule-5" })], where, { rules, known: [] });
    expect(sorted.failing).toEqual([]);
    expect(describeNotFailing(sorted, "Tasks at 390 px, light")).toBe('report only, rule 5, Tasks at 390 px, light: rule-5: button#pin "Pin": 16 × 16 px');
  });

  test("names a known finding no longer seen, so its entry can go", () => {
    const sorted = classify([], where, { known: [pin] });
    expect(sorted.failing).toEqual([]);
    expect(describeNotFailing(sorted, "Tasks at 390 px, light")).toMatch(/^known finding not seen, rule 2, Tasks at 390 px, light: Pin is 16 px\./);
  });

  test("rules 5 and 11 gate: their findings fail the check", () => {
    const live = { screen: "Live data: stale and lost", width: 1440, theme: "light" };
    const findings = [
      { ...live, check: "moved-while-paused", rule: 5, element: "#feed", measurement: "the feed changed while paused" },
      { ...live, check: "lost-as-failed", rule: 11, element: "#runs-list", measurement: "shows 1 Failed, not 0" },
    ];
    expect(classify(findings, live).failing).toEqual(findings);
  });

  test("rules 13 and 14 gate: their findings fail the check", () => {
    const inbox = { screen: "Inbox: a sign-off refused as changed", width: 1024, theme: "dark" };
    const findings = [
      { ...inbox, check: "trust-signable", rule: 13, element: 'button.btn.small "Approve"', measurement: "is a practice card's sign-off" },
      { ...inbox, check: "stale-retry", rule: 14, element: 'button.btn.small "Retry"', measurement: "still offers Retry" },
    ];
    expect(classify(findings, inbox).failing).toEqual(findings);
  });
});

test.describe("untrusted rendering (rule 12)", () => {
  const APP = "http://127.0.0.1:9";
  const IMAGE = '<img alt="build status" src="https://tracker.example/pixel.png">';

  /** The requests to other hosts a page made of `head` and `body` sends as it loads. */
  async function sent(page, head, body) {
    const urls = await watchOutbound(page, APP);
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>${head}</head><body><main>${body}</main></body></html>`);
    return outboundFailures(urls);
  }

  test("catches a remote image the page loads, naming its host, and aborts it", async ({ page }) => {
    const failures = await sent(page, "", IMAGE);
    expect(failures).toEqual([{
      check: "outbound", rule: 12, element: "tracker.example",
      measurement: "the page sent a request to https://tracker.example/pixel.png, a host other than the app's own",
    }]);
  });

  test("leaves alone a remote image the page's CSP blocks", async ({ page }) => {
    const csp = `<meta http-equiv="Content-Security-Policy" content="img-src 'self' data:">`;
    expect(await sent(page, csp, IMAGE)).toEqual([]);
  });

  test("catches a request's row without its hidden characters' marker, and leaves one with it alone", async ({ page }) => {
    const row = (text) => page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body><main>
      <ul><li data-request="5e6f7a8b"><p>Triage: for your information. 70% sure.</p><p>${text}</p></li></ul></main></body></html>`);
    await row("Hi Alice, the passkey review is done.");
    expect(await page.evaluate(hiddenMarker, "5e6f7a8b")).toEqual([expect.objectContaining({ check: "hidden-characters", rule: 12, element: 'li[data-request="5e6f7a8b"]' })]);
    await row('Hi Alice, the passkey review is done. <span class="chip">6 hidden characters</span>');
    expect(await page.evaluate(hiddenMarker, "5e6f7a8b")).toEqual([]);
    expect(await page.evaluate(hiddenMarker, "0000aaaa")).toEqual([expect.objectContaining({ measurement: "the request with hidden characters isn't on the screen" })]);
  });

  test("catches a page without a CSP, or one whose img-src allows remote images", () => {
    expect(cspFailures([])).toEqual([expect.objectContaining({ check: "csp", rule: 12, measurement: expect.stringContaining("has none") })]);
    for (const policy of ["default-src 'self'", "default-src 'self'; img-src *", "img-src 'self' data: https:"]) {
      expect(cspFailures([policy]), policy).toEqual([expect.objectContaining({ check: "csp", rule: 12, measurement: expect.stringContaining(policy) })]);
    }
  });

  test("leaves alone a CSP whose img-src is 'self' data:", () => {
    expect(cspFailures(["default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; frame-ancestors 'none'"])).toEqual([]);
    expect(cspFailures(["frame-ancestors 'none'", "img-src data: 'SELF'"])).toEqual([]);
  });
});

test.describe("trust labels (rule 13)", () => {
  const ICON = '<svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true"><path d="M4 20h4L19 9l-4-4L4 16z"/></svg>';
  /** A trust label as trustLabel() in ui/app/10-core.js draws it, of `kind` saying `words`, its
   * icon left out with `bare`. */
  const label = (kind, words, bare = false) => `<p class="trust-label trust-${kind}" data-trust="${kind}">${bare ? "" : ICON}<span>${words}</span></p>`;
  const PRACTICE = label("practice", "PRACTICE – nothing is sent");
  const LIVE = label("live", "LIVE – posts as alice");
  const DRAFT = label("draft", "Draft – nothing sent · to pull request acme/app#12");
  /** An Inbox card at `state` with `labels`, its text, and a sign-off, `disabled` or not. */
  const card = (state, labels, disabled = false) => `<ul><li class="inbox-proposal" data-proposal="7b8c9d0e-1" data-state="${state}">
    <p>Review</p>${labels}<div class="inbox-proposal-change"><pre>The passkey flow reads well.</pre></div>
    <button type="button" class="btn small primary inbox-sign-off"${disabled ? " disabled" : ""}>Post the review</button></li></ul>`;
  const trust = (failures) => failures.filter((f) => f.check.startsWith("trust-"));

  test("catches a label without its icon, or of an unknown kind, and one inside the drafted text", async ({ page }) => {
    const failures = trust(await found(page, `<ul><li class="inbox-proposal" data-state="done">
      ${label("ai", "Posted by Alice (AI) for you", true)}${label("robot", "Robot")}
      <div class="inbox-proposal-change">${LIVE}<pre>Done.</pre></div></li></ul>`));
    expect(failures).toEqual([
      expect.objectContaining({ check: "trust-look", rule: 13, element: expect.stringContaining('[data-trust="ai"]'), measurement: expect.stringContaining("draws no icon") }),
      expect.objectContaining({ check: "trust-look", rule: 13, element: expect.stringContaining('[data-trust="robot"]'), measurement: expect.stringContaining('is of kind "robot"') }),
      expect.objectContaining({ check: "trust-inside", rule: 13, element: expect.stringContaining('[data-trust="live"]'), measurement: expect.stringContaining("is inside the drafted text") }),
    ]);
  });

  test("catches a card that waits on you without its labels, a practice card's sign-off, and labels in other words", async ({ page }) => {
    const unlabelled = trust(await found(page, card("asking", "")));
    expect(unlabelled.map((f) => [f.check, f.measurement])).toEqual([
      ["trust-missing", "waits on you (asking) with no PRACTICE or LIVE label"],
      ["trust-missing", "waits on you (asking) with no draft label"],
    ]);
    const signable = trust(await found(page, card("practice", PRACTICE + DRAFT)));
    expect(signable).toEqual([expect.objectContaining({
      check: "trust-signable", rule: 13, element: expect.stringContaining('button.btn.small "Post the review"'),
    })]);
    const both = trust(await found(page, card("asking", PRACTICE + LIVE + DRAFT, true)));
    expect(both.map((f) => f.check)).toEqual(["trust-both"]);
    const worded = trust(await found(page, card("asking", label("practice", "Practice") + label("live", "Posts as alice") + label("draft", "Draft"), true)));
    expect(worded.map((f) => [f.check, f.measurement])).toEqual([
      ["trust-words", 'says "Practice", not "PRACTICE – nothing is sent"'],
      ["trust-words", 'says "Posts as alice", which doesn\'t start "LIVE – "'],
      ["trust-words", 'says "Draft", not that nothing is sent'],
      ["trust-both", "has 1 PRACTICE and 1 LIVE labels, not one of them"],
    ]);
    const chat = trust(await found(page, '<ul><li class="chat-action" data-chat-action="a1" data-state="draft"><h4>Send a mail</h4></li></ul>'));
    expect(chat).toEqual([expect.objectContaining({ check: "trust-missing", element: expect.stringContaining('[data-chat-action="a1"]'), measurement: "is a draft with no draft label" })]);
  });

  test("leaves alone cards with their labels, a practice one with no sign-off to press", async ({ page }) => {
    expect(trust(await found(page, card("practice", PRACTICE + DRAFT, true)))).toEqual([]);
    expect(trust(await found(page, card("asking", LIVE + DRAFT + label("ai", "AI draft: it posts with the label Alice (AI)"))))).toEqual([]);
    expect(trust(await found(page, `<ul><li class="chat-action" data-chat-action="a1" data-state="draft">
      ${label("draft", "AI draft – nothing sent · for ben@contoso.example")}</li></ul>`))).toEqual([]);
  });
});

test.describe("stale approvals (rule 14)", () => {
  const APP = "http://ux.test";
  /** A page whose card has `alert` as its alert and `buttons` as its buttons. */
  const cardPage = (alert, buttons = "") => `<!doctype html><html lang="en"><head><title>UX self-test</title></head><body><main>
    <ul><li class="inbox-proposal" data-proposal="7b8c9d0e-2"><p>Post the comment</p>
    <p class="form-error" id="said" role="alert">${alert}</p>${buttons}</li></ul></main></body></html>`;
  const refused = ["/api/inbox/runs/7b8c9d0e/proposals/2/sign-off"];

  test("catches a refusal as changed the page doesn't say is changed, and a card that offers its Retry", async ({ page }) => {
    await page.setContent(cardPage("it changed since you were shown it"));
    expect(await page.evaluate(staleShown, { refused, words: CHANGED_WORDS })).toEqual([{
      check: "stale-unsaid", rule: 14, element: "the screen",
      measurement: `the agent refused ${refused[0]} as changed, and no alert on the screen says "${CHANGED_WORDS}"`,
    }]);
    await page.setContent(cardPage(`${CHANGED_WORDS}: it changed since you were shown it`,
      '<button type="button" class="btn small" data-inbox-focus="7b8c9d0e-2-retry">Retry</button>'));
    expect(await page.evaluate(staleShown, { refused, words: CHANGED_WORDS })).toEqual([expect.objectContaining({
      check: "stale-retry", rule: 14, element: "button.btn.small",
    })]);
  });

  test("leaves alone a card that says it changed and asks for a new look", async ({ page }) => {
    await page.setContent(cardPage(`${CHANGED_WORDS}: it changed since you were shown it`,
      '<button type="button" class="btn small primary">Post the comment</button>'));
    expect(await page.evaluate(staleShown, { refused, words: CHANGED_WORDS })).toEqual([]);
    expect(await page.evaluate(staleShown, { refused: [], words: CHANGED_WORDS })).toEqual([]);
  });

  test("watches what the agent refuses as changed, and a screen that should refuse one and didn't", async ({ page }) => {
    await page.route(`${APP}/**`, (route) => {
      const { pathname } = new URL(route.request().url());
      if (pathname === refused[0]) return route.fulfill({ status: 409, json: { error: "it changed since you were shown it", reason: "changed" } });
      if (pathname === "/api/busy") return route.fulfill({ status: 409, json: { error: "it is being made" } });
      return route.fulfill({ contentType: "text/html", body: cardPage("") });
    });
    await page.goto(`${APP}/`);
    const post = (path) => Promise.all([page.waitForResponse(`${APP}${path}`), page.evaluate((p) => fetch(p, { method: "POST" }).then((r) => r.status), path)]);
    const unseen = watchStale(page, { expected: true });
    await post("/api/busy");
    expect(await unseen.failures()).toEqual([expect.objectContaining({ check: "stale-unseen", rule: 14 })]);
    const unsaid = watchStale(page);
    await post(refused[0]);
    expect(await unsaid.failures()).toEqual([expect.objectContaining({ check: "stale-unsaid", rule: 14, measurement: expect.stringContaining(refused[0]) })]);
    const said = watchStale(page, { expected: true });
    await post(refused[0]);
    await page.evaluate((words) => { document.querySelector("#said").textContent = `${words}: it changed since you were shown it`; }, CHANGED_WORDS);
    expect(await said.failures()).toEqual([]);
  });
});

/** The message box as ui/index.html and ui/md-preview.js build it, in Chat: Edit | Preview
 * over the text box, its hint under it, and Send, laid out by the page's own stylesheet. */
const APP_CSS = fileURLToPath(new URL("../../ui/app.css", import.meta.url));
const COMPOSER = `<form class="composer" id="composer" data-mode="chat"><div class="input-row">
  <label for="chat-input" class="visually-hidden">Message</label>
  <div class="md-box"><div class="md-switch-bar"><div class="md-switch" role="radiogroup" aria-label="Edit or preview your message">
    <button type="button" role="radio" class="md-switch-option" aria-checked="true">Edit</button>
    <button type="button" role="radio" class="md-switch-option" aria-checked="false" tabindex="-1">Preview</button></div></div>
    <textarea id="chat-input" rows="2"></textarea>
    <p class="muted small md-hint">Markdown: **bold**, *italic*, \`code\` · @ mentions a peer · Ctrl+Shift+P previews</p></div>
  <button type="submit" class="btn primary" id="send-btn"><span>Send</span></button></div></form>`;

/** The row check's failures on the message box, with `extra` CSS after the page's. */
async function composerRows(page, extra = "") {
  await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body><main>${COMPOSER}</main></body></html>`);
  await page.addStyleTag({ path: APP_CSS });
  if (extra) await page.addStyleTag({ content: extra });
  const { failures } = await uxFailures(page, { root: "#composer" });
  return only(failures, "alignment");
}

test.describe("the message box's Send (the conversation, Develop)", () => {
  test("catches Send beside an Edit | Preview box, lined up with neither the switch nor the text", async ({ page }) => {
    const failures = await composerRows(page, ".input-row:has(> .md-box) { flex-direction: row !important; align-items: flex-end !important; }");
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toContain("button#send-btn");
    expect(failures[0].measurement).toContain('in a row with button.md-switch-option "Edit"');
  });

  test("leaves Send alone under the box on the right, as the page's stylesheet lays it out", async ({ page }) => {
    expect(await composerRows(page)).toEqual([]);
    const box = await page.locator("#composer .md-box").boundingBox();
    const send = await page.locator("#send-btn").boundingBox();
    expect(send.y).toBeGreaterThanOrEqual(box.y + box.height);
    expect(send.x + send.width).toBeCloseTo(box.x + box.width, 0);
  });
});

test.describe("machine readings (the Peers pane)", () => {
  /** The readings failures on a pane of one machine: its numbers, then a chart laid out by `chart`. */
  async function readings(page, chart) {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 12px/1.5 sans-serif; margin: 8px; }</style></head><body>
      <aside id="peers-pane" style="width: 270px"><ul aria-label="Machine 0c6e7a52"><li>
        <span class="machine-stats" style="display: block">CPU 64% · 29.9 GiB of 32 GiB memory available · 412 GiB disk free</span>
        ${chart}</li></ul></aside></body></html>`);
    const { failures } = await uxFailures(page, { root: "#peers-pane", measure: machineReadings });
    return only(failures, "readings");
  }
  const label = `<span style="width: 52px; flex: none">Memory</span><span style="width: 149px; flex: none; height: 16px"></span>`;
  const said = "27 GiB–29.9 GiB, now 29.9 GiB available";

  test("catches a range in words squeezed beside the chart's bars", async ({ page }) => {
    const failures = await readings(page, `<span style="display: flex; gap: 6px">${label}<span class="chart-said">${said}</span></span>`);
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe(`span.chart-said "${said}" in Machine 0c6e7a52`);
    expect(failures[0].measurement).toMatch(/^[\d.]+ px of words in a [\d.]+ px wide column, on \d+ lines: under 160 px$/);
  });

  test("leaves a range in words on its own line under the bars alone", async ({ page }) => {
    const chart = `<span style="display: flex; flex-wrap: wrap; gap: 6px">${label}<span class="chart-said" style="flex: 1 1 100%; padding-left: 58px">${said}</span></span>`;
    expect(await readings(page, chart)).toEqual([]);
  });

  test("fails when the pane shows no chart", async ({ page }) => {
    const failures = await readings(page, "");
    expect(failures).toEqual([{ check: "readings", element: "#peers-pane .chart-said", measurement: "shows no chart ranges in words" }]);
  });
});

test.describe("New session's row (Develop)", () => {
  /** The failures on a Develop made of `body`, with its own assertion. */
  async function develop(page, body) {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 16px/1.4 sans-serif; margin: 8px; }</style></head><body><main id="main">${body}</main></body></html>`);
    const { failures } = await uxFailures(page, { root: "#main", measure: sessionRow });
    return failures;
  }
  const select = (style = "") => `<select id="develop-session"${style ? ` style="${style}"` : ""}><option>Passkey sign-in</option></select>`;

  test("catches New session lined up with the Session label, not its select", async ({ page }) => {
    const failures = only(await develop(page, `<div style="display: flex; gap: 8px; align-items: flex-start">
      <div><label for="develop-session" style="display: block">Session</label>${select()}</div>
      <button id="develop-new" type="button">New session</button></div>`), "session-row");
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe('button#develop-new "New session"');
    expect(failures[0].measurement).toMatch(/^beside select#develop-session labelled "Session", it shares neither the field's top nor its baseline \(it lines up with the field's label\): tops [\d.]+ px and [\d.]+ px/);
  });

  test("catches New session sharing only its bottom with a taller select, which the row check passes", async ({ page }) => {
    const failures = await develop(page, `<div style="display: flex; gap: 8px; align-items: flex-end">
      ${select("height: 40px")}<button id="develop-new" type="button" style="height: 24px">New session</button></div>`);
    expect(only(failures, "alignment")).toEqual([]);
    const row = only(failures, "session-row");
    expect(row).toHaveLength(1);
    expect(row[0].measurement).toMatch(/^beside select#develop-session, it shares neither the field's top nor its baseline: tops [\d.]+ px and [\d.]+ px/);
  });

  test("leaves New session alone when it shares the select's top", async ({ page }) => {
    const failures = await develop(page, `<div style="display: flex; gap: 8px; align-items: flex-end">
      <div><label for="develop-session" style="display: block">Session</label>${select("height: 28px")}</div>
      <button id="develop-new" type="button" style="height: 28px">New session</button></div>`);
    expect(only(failures, "session-row")).toEqual([]);
  });

  test("leaves New session alone on a line of its own, the search under it", async ({ page }) => {
    const failures = await develop(page, `<section style="display: flex; flex-direction: column; gap: 8px; width: 180px">
      <h2>Lead sessions</h2><button id="develop-new" type="button">New session</button>
      <form role="search" style="display: flex; flex-direction: column; gap: 4px">
        <label for="develop-search">Search sessions</label><input id="develop-search" type="search"></form></section>`);
    expect(only(failures, "session-row")).toEqual([]);
  });

  test("fails when Develop shows no New session", async ({ page }) => {
    const failures = only(await develop(page, "<p>No sessions</p>"), "session-row");
    expect(failures).toEqual([{ check: "session-row", element: "#main #develop-new", measurement: "shows no New session button" }]);
  });
});

test.describe("About's sections (Develop)", () => {
  /** The failures of an open About 640 px wide whose four section cards `grid` (CSS) lays out. */
  async function about(page, grid) {
    const card = (name) => `<section class="form-section" style="border: 1px solid; padding: 8px"><h3>${name}</h3><ul><li>A short bullet.</li></ul></section>`;
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 16px/1.4 sans-serif; margin: 8px; }</style></head><body><main id="main">
      <details id="develop-about" open style="width: 640px"><summary>About</summary>
        <p class="develop-about-summary">What a lead does, in a line.</p>
        <div class="develop-about-sections" style="${grid}">
          ${["What a lead does", "Where it runs", "Changes", "Follow-through"].map(card).join("")}</div>
      </details></main></body></html>`);
    const { failures } = await uxFailures(page, { root: "#main", measure: aboutLayout });
    return only(failures, "about-layout");
  }

  test("catches About's sections one under another where About is wide", async ({ page }) => {
    const failures = await about(page, "display: grid; grid-template-columns: 1fr; gap: 12px");
    expect(failures.map((f) => f.element)).toEqual([
      "#develop-about .develop-about-sections", 'section "Where it runs"', 'section "Follow-through"',
    ]);
    expect(failures[0].measurement).toBe("640 px wide in 1 column(s), not 2");
    expect(failures[1].measurement).toMatch(/^isn't beside section "What a lead does": it starts at [\d.]+ px/);
  });

  test("leaves About alone with its sections two by two where it is wide", async ({ page }) => {
    expect(await about(page, "display: grid; grid-template-columns: 1fr 1fr; gap: 12px")).toEqual([]);
  });
});

test.describe("The Stand-in dialog's layout", () => {
  /** The failures of a Stand-in dialog `width` px wide whose open tab, 300 px tall, holds `tab`. */
  async function standin(page, width, tab) {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 16px/1.4 sans-serif; margin: 8px; } select { width: 150px; }</style></head><body>
      <div id="standin-dialog" style="width: ${width}px"><section role="tabpanel" id="standin-panel-x" aria-label="Tab"
        tabindex="0" style="height: 300px; overflow-y: auto">${tab}</section></div></body></html>`);
    const { failures } = await uxFailures(page, { root: "#standin-dialog", measure: standinLayout });
    return only(failures, "standin-layout");
  }
  /** A tab with a form taller than the tab, its footer `footer` (CSS). */
  const form = (footer) => `<form><div style="height: 500px">Fields</div>
    <div class="form-footer" style="${footer}; background: #fff"><button class="btn primary" id="standin-x-submit">Save changes</button></div></form>`;
  /** A listed place whose row `row` (CSS) lays out its name, mode, when it answers and Remove. */
  const place = (row) => `<ul id="standin-listened-list"><li class="standin-entry">
    <div class="standin-place-row" style="${row}">
      <div class="standin-place-what" style="flex: 1 1 140px"><div class="standin-entry-head">Design review</div></div>
      <label><span>Mode</span> <select class="standin-listen-mode"><option>When I'm mentioned</option></select></label>
      <label><span>When it answers</span> <select class="standin-listen-when"><option>While I'm away</option></select></label>
      <button type="button">Remove</button></div></li></ul>`;
  /** Try it's question and result, laid out by `grid` (CSS). */
  const trial = (grid) => `<div class="standin-try" style="${grid}">
    <section class="form-section" style="height: 120px"><h3>Try a question</h3><form id="standin-try-form"></form></section>
    <section class="form-section"><h3>Result</h3><div id="standin-try-result">Take a message</div></section></div>`;
  const wraps = "display: flex; flex-wrap: wrap; align-items: flex-end; gap: 8px 12px";
  const fits = "display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 300px), 1fr)); gap: 12px";

  test("catches Save changes out of view as the tab scrolls, and leaves its footer alone once it sticks", async ({ page }) => {
    const failures = await standin(page, 800, form("position: static"));
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe('#standin-x-submit "Save changes"');
    expect(failures[0].measurement).toMatch(/^out of view in #standin-panel-x: the button runs from [\d.]+ to [\d.]+ px, the tab from [\d.]+ to [\d.]+ px$/);
    expect(await standin(page, 800, form("position: sticky; bottom: 0"))).toEqual([]);
  });

  test("catches a place's mode, when and Remove under its name where its row has room", async ({ page }) => {
    const failures = await standin(page, 800, place("display: flex; flex-direction: column; align-items: flex-start"));
    expect(failures.map((f) => f.element)).toEqual([
      "select.standin-listen-mode of the place Design review", "select.standin-listen-when of the place Design review",
      ".standin-place-row > button of the place Design review",
    ]);
    expect(failures[0].measurement).toMatch(/^not beside the place's name, though its [\d.]+ px row has room \([\d.]+ px\): /);
  });

  test("a chat the polls read keeps its name whole beside or above when, on a phone too", async ({ page }) => {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body>
      <ul class="standin-read-lines" id="reads"><li class="standin-read-line"><span class="standin-grow">Design review</span>
      <span class="muted small">Group chat, read Yesterday, 11:31 PM</span></li></ul></body></html>`);
    await page.addStyleTag({ path: APP_CSS });
    // The name had too little room only where the time nearly filled the row.
    for (let width = 160; width <= 320; width += 20) {
      await page.locator("#reads").evaluate((list, px) => { list.style.width = `${px}px`; }, width);
      const { failures } = await uxFailures(page, { root: "#reads" });
      expect(only(failures, "word-break"), `${width} px wide`).toEqual([]);
    }
  });

  test("leaves a place's row alone beside its name where it has room, and wrapped under it on a phone", async ({ page }) => {
    expect(await standin(page, 800, place(wraps))).toEqual([]);
    expect(await standin(page, 300, place(wraps))).toEqual([]);
  });

  test("catches a place's control over its name on a phone", async ({ page }) => {
    const failures = await standin(page, 300, place(`${wraps}; flex-direction: column-reverse`));
    expect(failures.length).toBeGreaterThan(0);
    expect(failures[0].measurement).toMatch(/^over the place's name: /);
  });

  test("catches Try it's result under the question where the tab has room for both", async ({ page }) => {
    const failures = await standin(page, 800, trial("display: grid; grid-template-columns: 1fr; gap: 12px"));
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe("#standin-try-result");
    expect(failures[0].measurement).toMatch(/^its result isn't beside the question: /);
  });

  test("leaves Try it alone side by side where it is wide, and the result under the question on a phone", async ({ page }) => {
    expect(await standin(page, 800, trial(fits))).toEqual([]);
    expect(await standin(page, 340, trial(fits))).toEqual([]);
  });

  test("catches Try it's result beside the question on a phone, over its room", async ({ page }) => {
    const failures = await standin(page, 340, trial("display: grid; grid-template-columns: 1fr 1fr; gap: 12px"));
    expect(failures).toHaveLength(1);
    expect(failures[0].measurement).toMatch(/^its result isn't under the question: /);
  });
});

test.describe("Branch or pull request's row (Documents)", () => {
  /**
   * The failures on a Documents form whose row aligns its items `align`: Documents of, Repository,
   * Branch or pull request with its three-line hint, and Show documents, which starts where the
   * inputs do. Its boxes hold their borders and padding, as ui/app.css sizes them, so each field
   * is 36 px tall. `branch` styles the Branch field.
   */
  async function form(page, { align = "flex-start", branch = "" } = {}) {
    const field = (id, label, hint = "") => `<label class="field" id="${id}-field"
      style="display: flex; flex-direction: column; gap: 4px; flex: 1 1 200px; min-width: 0; font-size: 13px">
      <span style="line-height: 20px">${label}</span>${id === "docs-at"
        ? `<input id="docs-at" type="text" style="height: 36px">`
        : `<select id="${id}" style="height: 36px"><option>app</option></select>`}${hint}</label>`;
    const hint = `<span style="display: block; height: 56px; font-size: 12.5px">A branch's name, or # and a pull request's number.</span>`;
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>*, *::before, *::after { box-sizing: border-box; } body { font: 14px/1.5 sans-serif; margin: 8px; }</style></head><body>
      <div id="docs-dialog" style="width: 960px"><form id="docs-form" style="display: flex; flex-wrap: wrap; align-items: ${align}; gap: 10px 12px">
        ${field("docs-source", "Documents of")}${field("docs-repo", "Repository")}${field("docs-at", "Branch or pull request", hint)}
        <div class="dialog-actions" style="margin-top: ${align === "flex-start" ? 24 : 0}px">
          <button type="submit" id="docs-submit" style="height: 36px">Show documents</button></div>
      </form></div></body></html>`);
    if (branch) await page.locator("#docs-at-field").evaluate((el, css) => { el.style.cssText += css; }, branch);
    const { failures } = await uxFailures(page, { root: "#docs-dialog", measure: branchRow });
    return only(failures, "branch-row");
  }

  test("catches the field 60 px higher than its row, its hint under it pushing it up", async ({ page }) => {
    const failures = await form(page, { align: "flex-end" });
    expect(failures.length).toBeGreaterThan(0);
    expect(failures[0].element).toBe('input#docs-at labelled "Branch or pull request"');
    expect(failures.map((f) => f.measurement)).toContainEqual(
      expect.stringMatching(/^it sits 60 px higher than select#docs-repo labelled "Repository" in its row, sharing neither its top nor its baseline: tops [\d.]+ px and [\d.]+ px/));
  });

  test("catches the field under a label that wraps, lower than its row", async ({ page }) => {
    const failures = await form(page, { branch: "flex: 0 0 120px" });
    expect(failures.map((f) => f.measurement)).toContainEqual(
      expect.stringMatching(/^it sits [\d.]+ px lower than select#docs-source labelled "Documents of" in its row/));
  });

  test("catches the field wrapped to a line of its own", async ({ page }) => {
    const failures = await form(page, { branch: "flex: 1 1 100%" });
    expect(failures).toEqual([{
      check: "branch-row", element: 'input#docs-at labelled "Branch or pull request"',
      measurement: 'it isn\'t on the line of select#docs-repo labelled "Repository": it wraps to a line of its own',
    }]);
  });

  test("leaves the field alone when its row aligns at the top, its hint hanging under it", async ({ page }) => {
    expect(await form(page)).toEqual([]);
  });

  test("fails when Documents shows no Branch or pull request field", async ({ page }) => {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body>
      <div id="docs-dialog"><p>Documents</p></div></body></html>`);
    expect(await page.evaluate(branchRow, { root: "#docs-dialog" })).toEqual([
      { check: "branch-row", element: "#docs-dialog #docs-at", measurement: "shows no Branch or pull request field" },
    ]);
  });
});

test.describe("a README table's header (Documents)", () => {
  /** The table-header failures on a page whose table's header cells are `heads`. */
  async function headers(page, heads) {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 14px/1.5 sans-serif; margin: 8px; } th, td { padding: 4px 8px; border: 1px solid #888; }</style>
      </head><body><table style="border-collapse: collapse"><thead><tr>${heads}</tr></thead>
      <tbody><tr><td>A</td><td>B</td><td>C</td></tr></tbody></table></body></html>`);
    return page.evaluate(tableHeaders, { root: "body" });
  }

  test("catches Provider crushed to Provi, broken inside the word", async ({ page }) => {
    const failures = await headers(page, `<th style="width: 30px; overflow-wrap: anywhere">Provider</th><th>Sign-in</th><th>Accounts</th>`);
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe('th "Provider"');
    expect(failures[0].measurement).toMatch(/^"Provider" breaks across \d lines in its 30 px wide column$/);
  });

  test("catches Provider cut off in a narrow column", async ({ page }) => {
    const failures = await headers(page, `<th><div style="width: 40px; overflow: hidden; white-space: nowrap">Provider</div></th><th>Sign-in</th><th>Accounts</th>`);
    expect(failures).toHaveLength(1);
    expect(failures[0].measurement).toMatch(/^"Provider" is [\d.]+ px wide, past its 40 px wide column$/);
  });

  test("catches a header broken at its hyphen", async ({ page }) => {
    const failures = await headers(page, `<th>Provider</th><th style="width: 30px">Sign-in</th><th>Accounts</th>`);
    expect(failures.map((f) => f.measurement)).toEqual([expect.stringMatching(/^"Sign-in" breaks across 2 lines/)]);
  });

  test("leaves a header whose words are whole alone", async ({ page }) => {
    expect(await headers(page, `<th>Provider</th><th>Sign-in</th><th>Accounts</th>`)).toEqual([]);
  });

  test("fails when there is no table with a Provider column", async ({ page }) => {
    expect(await headers(page, `<th>Name</th><th>Sign-in</th><th>Accounts</th>`)).toEqual([
      { check: "table-header", element: "body table th", measurement: "shows no table with a Provider column" },
    ]);
  });

  test("runs in the screen's frame, its failures named in the frame", async ({ page }) => {
    const table = `<table><tr><th style="width: 30px; overflow-wrap: anywhere">Provider</th></tr></table>`;
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body>
      <iframe id="frame" title="Documents" srcdoc="${table.replace(/"/g, "&quot;")}"></iframe></body></html>`);
    const { failures } = await uxFailures(page, { root: "body", frame: "#frame", frameMeasure: tableHeaders });
    expect(only(failures, "table-header").map((f) => f.element)).toEqual(['th "Provider" in the frame #frame']);
  });
});

test.describe("the plan graph's drawing and canvas", () => {
  /**
   * The graph-fit failures on a graph dialog of one card (300 × 94 at 16, 16 in the drawing's
   * units): its drawing `units` tall in its viewBox, drawn `drawn` px wide and tall (its units
   * at 100% by default), with `more` in it, on a stage at least `stage` tall, in a canvas
   * `canvas` tall (as tall as it holds by default) holding `tip` too.
   */
  async function graph(page, { units = 126, drawn = null, more = "", canvas = "auto", stage = "0", tip = "" } = {}) {
    const [w, h] = drawn ?? [800, units];
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 14px/1.5 sans-serif; margin: 8px; } .pg-edge { fill: none; stroke: #888; stroke-width: 2; }</style>
      </head><body><div id="graph-dialog" role="dialog" aria-label="Plan graph">
      <div class="pg-canvas" style="border: 1px solid #888; overflow: auto; height: ${canvas}; width: 840px">
        <div class="pg-stage" style="position: relative; width: max-content; min-height: ${stage}">
          <svg class="pg-svg" role="group" aria-label="Plan 2: 1 step" viewBox="0 0 800 ${units}" width="${w}" height="${h}" style="display: block">
            <g class="pg-node"><rect class="pg-box" x="16" y="16" width="300" height="94" fill="#eee"></rect></g>${more}</svg>
          ${tip}</div></div></div></body></html>`);
    const { failures } = await uxFailures(page, { root: "#graph-dialog", measure: graphFit });
    return only(failures, "graph-fit");
  }

  test("catches a drawing shrunk to 0.6×", async ({ page }) => {
    expect(await graph(page, { drawn: [480, 75.6] })).toEqual([
      { check: "graph-fit", element: "svg.pg-svg", measurement: "drawn at 0.60×: its 800 × 126 units in 480 × 75.6 px" },
    ]);
  });

  test("catches a one-row plan's drawing taller than its row", async ({ page }) => {
    expect(await graph(page, { units: 468 })).toEqual([{
      check: "graph-fit", element: "svg.pg-svg",
      measurement: "the drawing is 468 px tall, past the 126 px its steps and arrows need with its 16 px margin",
    }]);
  });

  test("catches a canvas taller than its drawing", async ({ page }) => {
    expect(await graph(page, { canvas: "468px" })).toEqual([{
      check: "graph-fit", element: "div.pg-canvas",
      measurement: "the canvas is 470 px tall around a 126 px drawing: it needs 128 px",
    }]);
  });

  test("leaves the room an arrow takes under the row alone", async ({ page }) => {
    const arrow = `<path class="pg-edge" d="M316 60 L336 60 L336 130 L600 130 L600 60"></path>`;
    expect(await graph(page, { units: 146, more: arrow })).toEqual([]);
  });

  test("leaves a canvas holding the tip under a card alone", async ({ page }) => {
    // As the plan graph shows it: the stage reaches down to the tip's bottom.
    const tip = `<div class="pg-tip" aria-hidden="true" style="position: absolute; top: 109px; left: 16px; width: 300px; height: 100px">Fix the README's provider table, and check its links.</div>`;
    expect(await graph(page, { tip, stage: "209px" })).toEqual([]);
  });

  test("leaves a drawing and a canvas that fit their row alone", async ({ page }) => {
    expect(await graph(page)).toEqual([]);
  });

  test("has its own size as soon as it is set, under reduced motion", async ({ page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body>
      <svg class="pg-svg" viewBox="0 0 1350 500"><text x="16" y="40" font-size="14">draft-login-form</text></svg></body></html>`);
    await page.addStyleTag({ path: APP_CSS });
    // Measured before and after in one task, with no frame between, as ui/plan-graph.js sizes it.
    const [before, after, scale] = await page.evaluate(() => {
      const svg = document.querySelector(".pg-svg");
      const width = () => svg.getBoundingClientRect().width;
      const icon = width();
      svg.style.width = "1350px";
      svg.style.height = "500px";
      return [icon, width(), svg.querySelector("text").getScreenCTM().a];
    });
    expect(before).toBe(16);
    expect(after).toBe(1350);
    expect(scale).toBeCloseTo(1, 2);
  });

  test("fails when the dialog shows no plan graph", async ({ page }) => {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body>
      <div id="graph-dialog"><p>Its steps were cleared from Tasks.</p></div></body></html>`);
    expect(await page.evaluate(graphFit, { root: "#graph-dialog" })).toEqual([
      { check: "graph-fit", element: "#graph-dialog .pg-svg", measurement: "shows no plan graph" },
    ]);
  });
});

test.describe("the plan table's step names and links", () => {
  const LINKS = `<button type="button" aria-label="Show its task: step wire-passkey-sign-in" style="width: 24px; height: 24px; padding: 0"></button>
    <a href="https://github.com/acme/app/issues/201">Issue #201</a><a href="https://github.com/acme/app/pull/7">PR #7</a>`;
  /**
   * The plan-table failures on a plan table of two steps, its second's name styled `name`, its
   * status `status` styled `said`, and its Links cell holding `links` in a line styled `line`.
   */
  async function table(page, { name = "", status = "Waiting for design", said = "", links = LINKS, line = "" } = {}) {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 14px/1.5 sans-serif; margin: 8px; } th, td { padding: 4px 8px; text-align: left; vertical-align: top; }
      .pg-links { display: flex; align-items: center; gap: 10px; white-space: nowrap; }</style></head><body>
      <div id="graph-dialog" role="dialog" aria-label="Plan graph"><table class="pg-table" style="border-spacing: 0">
      <caption>Plan 7</caption>
      <thead><tr><th scope="col">Step</th><th scope="col">Depends on</th><th scope="col">Status</th><th scope="col">Links</th></tr></thead>
      <tbody><tr data-step="design"><th scope="row" style="white-space: nowrap">design</th><td>—</td>
        <td>Done on builder-one in 3.1 s</td><td><div class="pg-links"><button type="button" aria-label="Show its task: step design" style="width: 24px; height: 24px; padding: 0"></button></div></td></tr>
      <tr data-step="wire-passkey-sign-in"><th scope="row" style="white-space: nowrap; ${name}">wire-passkey-sign-in</th>
        <td>design</td><td style="${said}">${status}</td>
        <td><div class="pg-links" style="${line}">${links}</div></td></tr></tbody></table></div></body></html>`);
    return page.evaluate(tableFit, { root: "#graph-dialog" });
  }

  test("catches a step name wrapping at its hyphen in its Step cell", async ({ page }) => {
    const failures = await table(page, { name: "white-space: normal; width: 60px" });
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe("Step cell of step wire-passkey-sign-in");
    expect(failures[0].measurement).toMatch(/^"wire-passkey-sign-in" breaks across [2-9] lines in its [\d.]+ px wide column$/);
  });

  test("catches a step name in a status wrapping at its hyphen", async ({ page }) => {
    const failures = await table(page, { status: "Waiting for wire-passkey-sign-in", said: "width: 90px" });
    expect(failures.map((f) => f.element)).toEqual(["Status cell of step wire-passkey-sign-in"]);
    expect(failures[0].measurement).toMatch(/^"wire-passkey-sign-in" breaks across [2-9] lines/);
  });

  test("catches the links spilling past their cell", async ({ page }) => {
    const failures = await table(page, { line: "width: 60px" });
    expect(failures.length).toBeGreaterThan(0);
    expect(failures.map((f) => f.element)).toContain('a "PR #7" in the Links cell of step wire-passkey-sign-in');
    expect(failures.find((f) => f.element.startsWith('a "PR #7"')).measurement).toMatch(/^it spills [\d.]+ px past the right of its [\d.]+ × [\d.]+ px cell$/);
  });

  test("catches the Links cell pushed out of its row", async ({ page }) => {
    const failures = await table(page, { line: "position: relative; top: 60px" });
    expect(failures.map((f) => f.element)).toContain('a "Issue #201" in the Links cell of step wire-passkey-sign-in');
    expect(failures.find((f) => f.element.startsWith('a "Issue #201"')).measurement).toMatch(/past the bottom of its/);
  });

  test("catches the links wrapped to another line", async ({ page }) => {
    const failures = await table(page, { line: "flex-wrap: wrap; width: 70px" });
    expect(failures.some((f) => f.element.endsWith("in the Links cell of step wire-passkey-sign-in")
      && /^it wraps to another line than button "Show its task: step wire-passkey-sign-in"/.test(f.measurement))).toBe(true);
  });

  test("leaves a table whose names are whole and whose links fit their rows alone", async ({ page }) => {
    expect(await table(page, { status: 'Waiting for <span style="white-space: nowrap">wire-passkey-sign-in</span>', said: "width: 90px" })).toEqual([]);
  });

  test("fails when a row has no links to measure", async ({ page }) => {
    const button = `<button type="button" aria-label="Show its task: step wire-passkey-sign-in" style="width: 24px; height: 24px"></button>`;
    expect(await table(page, { links: button })).toEqual([{
      check: "plan-table", element: "table.pg-table",
      measurement: "has no row with 2 links or more (the step's button and its issue or pull request) to measure",
    }]);
  });

  test("fails when the dialog shows no plan table", async ({ page }) => {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body>
      <div id="graph-dialog"><p>Its steps were cleared from Tasks.</p></div></body></html>`);
    expect(await page.evaluate(tableFit, { root: "#graph-dialog" })).toEqual([
      { check: "plan-table", element: "#graph-dialog table.pg-table", measurement: "shows no plan table" },
    ]);
  });
});

test.describe("the plan editor page's Run plan footer", () => {
  /**
   * The plan-editor-footer failures on a plan editor page laid out `layout`, in view `view`
   * with a plan of `lines` lines, whose body, styled `body`, holds `tall` px of cards, and whose
   * footer, styled `foot`, holds Run plan (with `run` on it), after the body or, `inBody`, at
   * its end; `more` after the page.
   */
  async function footer(page, { layout = "", view = "builder", lines = 12, body = "", tall = 2000, foot = "position: sticky; bottom: 0", run = "", inBody = false, more = "" } = {}) {
    const plan = Array.from({ length: lines }, (_, i) => `part-${i + 1} @builder-one:app Write part ${i + 1}`).join("\n");
    const end = `<div class="editor-foot" style="${foot}"><button type="button" id="plan-editor-run" ${run}>Run plan</button></div>`;
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 14px/1.5 sans-serif; margin: 0; } .editor-foot { display: flex; justify-content: flex-end; padding: 8px 16px; background: #fff; }</style>
      </head><body><main id="plan-editor-page" style="${layout}"><h1 tabindex="-1">Plan editor</h1>
      <div id="plan-editor-body" data-view="${view}" style="${body}"><textarea id="plan-editor-text" hidden>${plan}</textarea>
        <div style="height: ${tall}px">Cards</div>${inBody ? end : ""}</div>${inBody ? "" : end}
      </main>${more}</body></html>`);
    return page.evaluate(planEditorFooter, { root: "#plan-editor-page" });
  }
  /** The page's own layout: the body scrolls between the heading and the footer. */
  const COLUMN = { layout: "display: flex; flex-direction: column; height: 100vh", body: "flex: 1; min-height: 0; overflow-y: auto", foot: "" };

  test("catches a footer that scrolls away with the page", async ({ page }) => {
    const failures = await footer(page, { foot: "" });
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe("#plan-editor-run");
    expect(failures[0].measurement).toMatch(/^Run plan is out of the \d+ × \d+ px window as the page shows it: .*; its footer doesn't stay in view$/);
  });

  test("catches a footer at the end of the body that scrolls", async ({ page }) => {
    const failures = await footer(page, { ...COLUMN, inBody: true });
    expect(failures).toHaveLength(1);
    expect(failures[0].element).toBe("#plan-editor-run");
    expect(failures[0].measurement).toMatch(/^Run plan is out of the \d+ × \d+ px window as the page shows it: /);
  });

  test("catches Run plan under something drawn over it", async ({ page }) => {
    const toast = '<div id="toast" style="position: fixed; left: 0; right: 0; bottom: 0; height: 80px; background: #eee">Saved</div>';
    const failures = await footer(page, { more: toast });
    expect(failures).toHaveLength(1);
    expect(failures[0].measurement).toMatch(/^Run plan is under #toast as the page shows it, at [\d.]+, [\d.]+ px$/);
  });

  test("fails when nothing scrolls in the Builder view of a long plan, so it can't see the footer stay", async ({ page }) => {
    expect(await footer(page, { tall: 100 })).toEqual([{
      check: "plan-editor-footer", element: "#plan-editor-page",
      measurement: "nothing scrolls in the Builder view of a plan of 12 lines, so the check can't see Run plan stay in view",
    }]);
    expect(await footer(page, { tall: 100, lines: 3 })).toEqual([]);
  });

  test("fails when Run plan is hidden, except in Describe", async ({ page }) => {
    for (const view of ["builder", "text", "graph"]) {
      expect(await footer(page, { view, run: "hidden" })).toEqual([
        { check: "plan-editor-footer", element: "#plan-editor-run", measurement: `Run plan isn't shown in the ${view} view` },
      ]);
    }
    expect(await footer(page, { view: "describe", run: "hidden" })).toEqual([]);
  });

  test("leaves a sticky footer, and a footer under the part that scrolls, alone", async ({ page }) => {
    expect(await footer(page)).toEqual([]);
    expect(await footer(page, COLUMN)).toEqual([]);
  });

  test("fails when the page isn't there", async ({ page }) => {
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title></head><body><p>Tasks</p></body></html>`);
    expect(await page.evaluate(planEditorFooter, { root: "#plan-editor-page" })).toEqual([
      { check: "plan-editor-footer", element: "#plan-editor-page", measurement: "isn't on the page" },
    ]);
  });
});

test.describe("Board items' label chips (#2812)", () => {
  /**
   * The board-items failures at 390 px on a card of a long title whose labels are `labels`
   * (each [what it is, its name]), laid out `wrap` (the .tracker-labels flex-wrap), with no
   * run's card.
   */
  async function chips(page, { labels, wrap = "wrap" }) {
    await page.setViewportSize({ width: 390, height: 800 });
    const chip = ([kind, name]) => `<span class="tracker-label ${kind}"><span class="visually-hidden">${kind} </span>${name}</span>`;
    await page.setContent(`<!doctype html><html lang="en"><head><title>UX self-test</title>
      <style>body { font: 14px/1.5 sans-serif; margin: 0; } #tracker-items-dialog { width: 358px; margin: 16px; }
        ul { list-style: none; margin: 0; padding: 0; } .tracker-item { border: 1px solid #888; padding: 8px; }
        .tracker-item-main { display: flex; flex-wrap: wrap; gap: 4px 8px; min-width: 0; }
        .tracker-labels { display: inline-flex; flex-wrap: ${wrap}; gap: 4px; min-width: 0; max-width: 100%; }
        .tracker-label { position: relative; padding: 0 6px; border: 1px solid #888; border-radius: 999px; font-size: 12px; white-space: nowrap; }
        .visually-hidden { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }</style>
      </head><body><main><div id="tracker-items-dialog"><ul><li class="tracker-item">
        <div class="tracker-item-main"><span class="tracker-item-title">#105 Fix the flaky upload test on Windows runners</span>
          <span class="tracker-item-facts">open</span>
          <span class="tracker-labels">${labels.map(chip).join("")}</span></div>
      </li></ul></div></main></body></html>`);
    return page.evaluate(boardItemsFlow, { root: "#tracker-items-dialog", run: null });
  }
  const MANY = [["priority", "P1"], ["severity", "Sev2"], ["kind", "bug"], ["label", "needs-triage"], ["label", "area-uploads"], ["label", "windows-only"], ["label", "good-first-issue"]];

  test("leaves chips that wrap onto more lines at 390 px alone", async ({ page }) => {
    expect(await chips(page, { labels: MANY })).toEqual([]);
  });

  test("catches chips on one line that spill past their card", async ({ page }) => {
    const failures = await chips(page, { labels: MANY, wrap: "nowrap" });
    expect(failures.length).toBeGreaterThan(0);
    expect(failures.every((f) => f.check === "board-items")).toBe(true);
    expect(failures[0].measurement).toMatch(/^spills [\d.]+ px past its card$/);
  });

  test("catches a chip that doesn't say what it is in words", async ({ page }) => {
    const failures = await chips(page, { labels: [["priority", "P1"], ["", "bug"]] });
    expect(failures).toEqual([{
      check: "board-items", element: 'the label "bug" in the card of #105 Fix the flaky upload test on Window',
      measurement: 'says "bug", not what it is and its name ("priority P1", "label docs")',
    }]);
  });
});

test.describe("page errors", () => {
  /** Serves a page from a made-up host: `/` loads `scripts` in order, each answered by `served`
   * (its body, or null for a 404); any other path is a 404. Returns the watcher on its context. */
  async function servedPage(page, scripts, served) {
    const errors = new PageErrors();
    errors.watch(page.context());
    await page.route("http://ux-self-test.invalid/**", (route) => {
      const { pathname } = new URL(route.request().url());
      if (pathname === "/") {
        const tags = scripts.map((name) => `<script defer src="/${name}?v=1"></script>`).join("");
        return route.fulfill({ contentType: "text/html", body: `<!doctype html><html lang="en"><head><title>Page errors</title>${tags}</head><body><main>Page</main></body></html>` });
      }
      const body = served[pathname.slice(1)];
      return body == null ? route.fulfill({ status: 404, body: "" }) : route.fulfill({ contentType: "text/javascript", body });
    });
    await page.goto("http://ux-self-test.invalid/");
    return errors;
  }

  test("fails on an uncaught error and on a script that fails to load, naming each, and only lists console errors", async ({ page }, testInfo) => {
    const errors = await servedPage(page, ["broken.js", "gone.js"], {
      "broken.js": 'console.error("an expected failed request"); throw new Error("a bundle that breaks the page");',
    });
    await expect.poll(() => errors.failures.join("\n")).toContain("a bundle that breaks the page");
    await expect.poll(() => errors.failures.join("\n")).toContain("the script http://ux-self-test.invalid/gone.js failed to load: HTTP 404");
    expect(errors.failures).toHaveLength(2);
    expect(errors.consoleLines().join("\n")).toContain("an expected failed request");
    await expect(errors.report(testInfo)).rejects.toThrow(/^the page broke: 2 uncaught error\(s\) or script\(s\) that failed to load/);
  });

  test("passes a page whose scripts load and run, though it logs console errors", async ({ page }, testInfo) => {
    const errors = await servedPage(page, ["fine.js"], {
      "fine.js": 'console.error("an offline test peer"); fetch("/missing").catch(() => {}); document.body.dataset.ran = "yes";',
    });
    await expect(page.locator("body")).toHaveAttribute("data-ran", "yes");
    await expect.poll(() => errors.consoleLines().join("\n")).toContain("an offline test peer");
    expect(errors.failures).toEqual([]);
    await errors.report(testInfo);
  });
});

test("a page without faults passes every check", async ({ page }) => {
  expect(await found(page, `<h1>Settings</h1><div style="display: flex; gap: 8px; align-items: flex-end">
    <div><label for="f" style="display: block">Folder</label><input id="f" type="text"></div>
    <button type="button">Save</button></div><p>Short words that fit.</p>`)).toEqual([]);
});
