// Rules 5 and 11 of #2565 (#2619): the page's live data. The feed, Tasks and the evidence runs
// change by themselves as the agent's event stream (/api/events) brings news; these rules keep
// that still while someone reads it, and honest when the page can't hear the agent. The
// `live-data` project (tests/live-data.spec.mjs) runs them on the test agent's page, and each
// finding is one of
//
// Rule 5, a real pause for live updates (WCAG 2.2.2):
//   pause-control       no "Pause live updates" button with aria-pressed, or a press doesn't turn
//                       it on, and the next off
//   paused-count        pressed, the control and each part don't say "Paused · N updates
//                       waiting", N counting at least what the stream brought meanwhile
//   moved-while-paused  pressed, the feed, Tasks or the evidence runs changed: a message, a
//                       task, a running time, or the runs read again
//   resume              resumed, the page still says Paused, or doesn't show what waited
//
// Rule 11, stale and disconnected states:
//   live-stamp          a part doesn't say "Live · updated …", or still says "just now" long
//                       after the page last heard from the agent
//   last-seen           the stream lost, a part doesn't say "Last seen …", or its cards went
//   lost-banner         the stream lost, not one "Reconnecting…" banner, or the banner has no
//                       Lost contact status
//   lost-as-failed      lost contact shown as Failed: in the banner, in a part's stamp, or as
//                       more Failed chips in a part than before
//   banner-stays        the agent back, the banner or a "Last seen" stays
//   hidden-return       a hidden tab shown again, after the agent changed meanwhile, doesn't
//                       read the agent's state again, or doesn't say "updated just now"
//
// checkPause and checkStale open the page with its stream wrapped (watchLiveStream), so they can
// bring it news and drop its stream; liveView reads what the page shows, and pauseFindings and
// staleFindings turn what was read into findings.

/** The live parts: each one's list and the stamp that says how fresh it is (ui/index.html). */
export const PARTS = [
  { name: "feed", list: "#feed", stamp: "#feed-live" },
  { name: "Tasks", list: "#task-list", stamp: "#tasks-live" },
  { name: "evidence runs", list: "#runs-list", stamp: "#runs-live" },
];

/** The pause's name: it stays as it is pressed, and aria-pressed says it is on. */
export const PAUSE_NAME = "Pause live updates";

/** How long a hidden tab waits, unheard, before its stamps must say a time, not "just now". */
export const STALE_MS = 90000;

const WAITING = /^Paused · (?:no updates|(\d+) updates?) waiting$/;
const LIVE = /^Live · updated .+$/;
const LAST_SEEN = /^Last seen .+$/;
const JUST_NOW = /updated just now$/i;

/** The number of updates "Paused · N updates waiting" says, 0 for "no updates", or null if
 * `text` doesn't say that. */
export function waitingCount(text) {
  const m = WAITING.exec(text ?? "");
  if (!m) return null;
  return m[1] ? Number(m[1]) : 0;
}

/**
 * An init script: wraps the page's EventSource, so a test can bring the page an event as the
 * agent sends one (`window.__liveStream.send(msg)`) and end its open streams as a lost
 * connection does (`drop()`). Self-contained: Playwright sends its source to the page.
 */
export function watchLiveStream() {
  const Native = window.EventSource;
  if (!Native || window.__liveStream) return;
  const opened = [];
  window.EventSource = class extends Native {
    constructor(...args) {
      super(...args);
      opened.push(this);
    }
  };
  window.__liveStream = {
    send(msg) {
      const source = opened.filter((s) => s.readyState === Native.OPEN).at(-1);
      if (!source) return false;
      source.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(msg) }));
      return true;
    },
    drop() {
      for (const source of opened.filter((s) => s.readyState !== Native.CLOSED)) {
        source.close();
        source.dispatchEvent(new Event("error"));
      }
    },
  };
}

/**
 * In the page: what its live data shows. `control` is the pause ({ pressed, waiting }: its
 * aria-pressed and the shown text that describes it), or null; `parts` each part's list
 * ({ list: its text, cards, failed: its Failed chips, stamp: its stamp's text, null if hidden });
 * `banners` each shown banner that says "Reconnecting" ({ element, text, statuses }).
 * Self-contained: Playwright sends its source to the page.
 */
export function liveView({ parts, name }) {
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const describe = (el) => {
    let said = el.localName;
    if (el.id) said += `#${el.id}`;
    const classes = typeof el.className === "string" ? el.className.split(/\s+/).filter(Boolean).slice(0, 2) : [];
    if (classes.length) said += `.${classes.join(".")}`;
    return said;
  };
  const shown = (el) => {
    if (el.closest("[hidden]")) return false;
    return el.checkVisibility ? el.checkVisibility({ checkVisibilityCSS: true }) : true;
  };
  const button = [...document.querySelectorAll("button")]
    .find((b) => words(b.getAttribute("aria-label") ?? b.textContent) === name);
  const control = button ? {
    pressed: button.getAttribute("aria-pressed"),
    waiting: (button.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean)
      .map((id) => document.getElementById(id))
      .filter((d) => d && !d.hidden)
      .map((d) => words(d.textContent))
      .filter(Boolean)
      .join(" ") || null,
  } : null;
  const read = {};
  for (const part of parts) {
    const list = document.querySelector(part.list);
    const stamp = document.querySelector(part.stamp);
    read[part.name] = {
      list: list ? words(list.textContent) : null,
      cards: list ? list.children.length : 0,
      failed: list ? list.querySelectorAll('.status[data-status="failed"]').length : 0,
      stamp: stamp && !stamp.hidden ? words(stamp.textContent) : null,
    };
  }
  // A banner's own parts (its text's span) aren't banners of their own.
  const found = [...document.querySelectorAll('[class*="banner"]')]
    .filter((b) => shown(b) && /Reconnecting/.test(b.textContent));
  const banners = found
    .filter((b) => !found.some((o) => o !== b && o.contains(b)))
    .map((b) => ({
      element: describe(b),
      text: words(b.textContent),
      statuses: [...b.querySelectorAll(".status")].map((s) => s.dataset.status ?? ""),
    }));
  return { control, parts: read, banners };
}

/** Where `before` and `after` first differ, a little of each around it. */
export function firstChange(before, after) {
  const a = before ?? "";
  const b = after ?? "";
  let i = 0;
  while (i < a.length && i < b.length && a[i] === b[i]) i++;
  const from = Math.max(0, i - 20);
  const cut = (s) => `${from ? "…" : ""}${s.slice(from, i + 30)}${s.length > i + 30 ? "…" : ""}`;
  return `"${cut(a)}" became "${cut(b)}"`;
}

const quote = (text) => (text ? `"${text}"` : "nothing");
const says = (part) => (part?.stamp ? `says "${part.stamp}"` : "shows no stamp");

/**
 * Rule 5's findings on what the page showed (liveView's): `start`, before the pause is pressed;
 * `pressed`, at once after; `held`, after the stream brought `sent.count` updates or more (one
 * a message saying `sent.feedText`) and the page's clock ticked; `resumed`, after the pause is
 * pressed again. `runsReadPaused` and `runsReadResumed` count the evidence runs' reads while
 * paused and after Resume. A missing view skips what it would show.
 */
export function pauseFindings({ start, pressed = null, held = null, resumed = null, runsReadPaused = 0, runsReadResumed = 1, sent = { count: 0, feedText: null } }) {
  const found = [];
  const fail = (check, element, measurement) => found.push({ check, rule: 5, element, measurement });
  const button = `button "${PAUSE_NAME}"`;
  if (!start?.control) {
    fail("pause-control", button, "the page has no Pause live updates button, so what changes by itself can't be paused (WCAG 2.2.2)");
    return found;
  }
  if (start.control.pressed !== "false") {
    fail("pause-control", button, `starts with aria-pressed ${quote(start.control.pressed)}, not "false"`);
  }
  if (pressed) {
    if (pressed.control?.pressed !== "true") {
      fail("pause-control", button, `pressed, its aria-pressed is ${quote(pressed.control?.pressed)}, not "true"`);
    }
    if (waitingCount(pressed.control?.waiting) === null) {
      fail("paused-count", button, `pressed, it says ${quote(pressed.control?.waiting)}, not "Paused · N updates waiting"`);
    }
  }
  if (held) {
    const n = waitingCount(held.control?.waiting);
    if (n === null || n < sent.count) {
      fail("paused-count", button, `after the stream brought ${sent.count} updates, it says ${quote(held.control?.waiting)}, not "Paused · ${sent.count} updates waiting" or more`);
    }
    for (const part of PARTS) {
      const now = held.parts?.[part.name];
      if (waitingCount(now?.stamp) === null) {
        fail("paused-count", part.stamp, `paused, the ${part.name} ${says(now)}, not "Paused · N updates waiting"`);
      }
      const was = pressed?.parts?.[part.name];
      if (was && now && was.list !== now.list) {
        fail("moved-while-paused", part.list, `the ${part.name} changed while paused: ${firstChange(was.list, now.list)}`);
      }
    }
    if (runsReadPaused > 0) {
      fail("moved-while-paused", "#runs-list", `the evidence runs were read again ${runsReadPaused} time(s) while paused`);
    }
  }
  if (resumed) {
    if (resumed.control?.pressed !== "false") {
      fail("resume", button, `resumed, its aria-pressed is ${quote(resumed.control?.pressed)}, not "false"`);
    }
    if (resumed.control?.waiting) fail("resume", button, `resumed, it still says "${resumed.control.waiting}"`);
    for (const part of PARTS) {
      const now = resumed.parts?.[part.name];
      if (waitingCount(now?.stamp) !== null) fail("resume", part.stamp, `resumed, the ${part.name} still ${says(now)}`);
    }
    if (sent.feedText && !(resumed.parts?.feed?.list ?? "").includes(sent.feedText)) {
      fail("resume", "#feed", `resumed, the feed doesn't show the message that waited ("${sent.feedText}")`);
    }
    if (runsReadResumed < 1) fail("resume", "#runs-list", "resumed, the evidence runs that waited weren't read");
  }
  return found;
}

/**
 * Rule 11's findings on what the page showed (liveView's): `live`, with its stream open;
 * `lost`, once the stream dropped and the agent stopped answering; `back`, once the agent
 * answered again; `stale`, a hidden tab STALE_MS after it last heard from the agent; and
 * `returned`, that tab shown again, `refetched` if it read the agent's state again. A missing
 * view skips what it would show.
 */
export function staleFindings({ live = null, lost = null, back = null, stale = null, returned = null, refetched = true }) {
  const found = [];
  const fail = (check, element, measurement) => found.push({ check, rule: 11, element, measurement });
  const each = (view, fn) => {
    for (const part of PARTS) fn(part, view.parts?.[part.name] ?? null);
  };
  if (live) {
    each(live, (part, now) => {
      if (!LIVE.test(now?.stamp ?? "")) fail("live-stamp", part.stamp, `the ${part.name} ${says(now)}, not "Live · updated …"`);
    });
  }
  if (lost) {
    if (lost.banners.length !== 1) {
      fail("lost-banner", lost.banners[1]?.element ?? "the page", lost.banners.length
        ? `${lost.banners.length} banners say Reconnecting…, not one: ${lost.banners.map((b) => b.element).join(", ")}`
        : "the stream lost, no banner says Reconnecting…");
    }
    for (const banner of lost.banners) {
      if (!banner.statuses.includes("lost_contact")) {
        fail("lost-banner", banner.element, `has no Lost contact status (its statuses: ${banner.statuses.join(", ") || "none"})`);
      }
      if (banner.statuses.includes("failed") || /\bFailed\b/.test(banner.text)) {
        fail("lost-as-failed", banner.element, `shows lost contact as Failed: "${banner.text}"`);
      }
    }
    each(lost, (part, now) => {
      if (!LAST_SEEN.test(now?.stamp ?? "")) fail("last-seen", part.stamp, `the stream lost, the ${part.name} ${says(now)}, not "Last seen …"`);
      if (/\bFailed\b/.test(now?.stamp ?? "")) fail("lost-as-failed", part.stamp, `the stream lost, the ${part.name} ${says(now)}`);
      const was = live?.parts?.[part.name];
      if (!was || !now) return;
      if (now.cards < was.cards) {
        fail("last-seen", part.list, `the stream lost, the ${part.name} went from ${was.cards} cards to ${now.cards}: they stay, marked last seen`);
      }
      if (now.failed > was.failed) {
        fail("lost-as-failed", part.list, `the stream lost, the ${part.name} shows ${now.failed} Failed, not ${was.failed} as before`);
      }
    });
  }
  if (back) {
    for (const banner of back.banners) fail("banner-stays", banner.element, `the agent back, it still says "${banner.text}"`);
    each(back, (part, now) => {
      if (LAST_SEEN.test(now?.stamp ?? "")) fail("banner-stays", part.stamp, `the agent back, the ${part.name} still ${says(now)}`);
    });
  }
  if (stale) {
    each(stale, (part, now) => {
      if (JUST_NOW.test(now?.stamp ?? "") || !/updated .+/i.test(now?.stamp ?? "")) {
        fail("live-stamp", part.stamp, `${STALE_MS / 1000} s after the page last heard from the agent, the ${part.name} ${says(now)}, not the time it was updated`);
      }
    });
  }
  if (returned) {
    if (!refetched) fail("hidden-return", "the page", "a hidden tab shown again didn't read the agent's state again");
    each(returned, (part, now) => {
      if (!JUST_NOW.test(now?.stamp ?? "")) fail("hidden-return", part.stamp, `a hidden tab shown again, the ${part.name} ${says(now)}, not "updated just now"`);
    });
  }
  return found;
}

/** What the page shows of its live data now. */
const view = (page) => page.evaluate(liveView, { parts: PARTS, name: PAUSE_NAME });

/** Waits until `ok(view)` or `ms` pass, and returns the last view: the findings say what is
 * wrong with it, so a wait that runs out doesn't fail here. */
async function viewWhen(page, ok, ms) {
  const end = Date.now() + ms;
  for (;;) {
    const now = await view(page);
    if (ok(now) || Date.now() > end) return now;
    await page.waitForTimeout(250);
  }
}

const everyPart = (v, test) => PARTS.every((part) => test(v.parts?.[part.name]?.stamp ?? ""));

/** Calls the agent's API as the test, not as the page. */
async function agentCall(agent, route) {
  const res = await fetch(`${agent.origin}${route}`, { headers: { Authorization: `Bearer ${agent.token}` } });
  if (!res.ok) throw new Error(`GET ${route}: ${res.status}`);
  return res.json();
}

/** Adds a skill to `agent` as the test, not as the page: the agent tells its pages' streams. */
async function agentAddSkill(agent, name) {
  const res = await fetch(`${agent.origin}/api/skills`, {
    method: "POST",
    headers: { Authorization: `Bearer ${agent.token}`, "Content-Type": "application/json" },
    body: JSON.stringify({
      name, text: `---\nname: ${name}\ndescription: Steps added while the page's tab was hidden.\n---\n\nCheck the page.\n`,
    }),
  });
  if (!res.ok) throw new Error(`POST /api/skills: ${res.status}`);
}

/** Opens `agent`'s page with its stream wrapped, and Tasks shown with the evidence runs in view
 * (they are read as they come into view, #3182), once its parts have said how fresh they are
 * (or 20 s passed). */
async function openLive(page, agent) {
  await page.addInitScript(watchLiveStream);
  await page.goto(agent.link);
  await page.locator("#me-name", { hasText: /^boss$/ }).waitFor();
  const tab = page.locator("#tasks-pane-tab");
  if (await tab.isVisible()) await tab.click();
  const toggle = page.locator("#tasks-pane .pane-toggle");
  if ((await toggle.isVisible()) && (await toggle.getAttribute("aria-expanded")) === "false") await toggle.click();
  await page.locator("#runs-h").scrollIntoViewIfNeeded();
  return viewWhen(page, (v) => everyPart(v, (s) => LIVE.test(s)), 20000);
}

/** Counts the page's GET requests to `pathname`, as they are sent. */
function countRequests(page, pathname) {
  const count = { n: 0 };
  page.on("request", (request) => {
    if (request.method() === "GET" && new URL(request.url()).pathname === pathname) count.n++;
  });
  return count;
}

/**
 * Rule 5 on `agent`'s page: presses Pause live updates, brings the page a peer's message, a step
 * that finished and new evidence runs, lets its clock tick, then resumes. Returns its findings.
 */
export async function checkPause(page, agent) {
  const runs = countRequests(page, "/api/runs");
  const start = await openLive(page, agent);
  if (!start.control) return pauseFindings({ start });
  const pause = page.getByRole("button", { name: PAUSE_NAME, exact: true });
  await pause.click();
  const pressed = await view(page);
  const readBefore = runs.n;
  const { tasks } = await agentCall(agent, "/api/state");
  const step = tasks.find((t) => t.status === "running");
  const feedText = `A message that waits for Resume (${Date.now()})`;
  await page.evaluate(({ item, task }) => {
    window.__liveStream.send({ type: "feed", item });
    if (task) window.__liveStream.send({ type: "task", task });
    window.__liveStream.send({ type: "runs" });
  }, {
    item: { id: Number.MAX_SAFE_INTEGER, kind: "chat", from: "builder-one", text: feedText, ts: Date.now() },
    task: step ? { ...step, status: "done" } : null,
  });
  // Two ticks of the page's clock and more: a running time that still moved shows.
  await page.waitForTimeout(2500);
  // A newer Tasks state stands for the step that finished, so only the message and the runs
  // are sure to be counted.
  const held = await view(page);
  const runsReadPaused = runs.n - readBefore;
  // Resume reads the runs as its click is handled, before the click returns: count from before.
  const readAtResume = runs.n;
  await pause.click();
  await page.locator("#feed").getByText(feedText).waitFor({ timeout: 10000 }).catch(() => {});
  const end = Date.now() + 10000;
  while (runs.n === readAtResume && Date.now() < end) await page.waitForTimeout(250);
  const resumed = await view(page);
  return pauseFindings({
    start, pressed, held, resumed, runsReadPaused, runsReadResumed: runs.n - readAtResume,
    sent: { count: 2, feedText },
  });
}

/** Shows or hides the tab, as the page reads it. */
async function setShown(page, shown) {
  await page.evaluate((visible) => {
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => (visible ? "visible" : "hidden") });
    Object.defineProperty(document, "hidden", { configurable: true, get: () => !visible });
    document.dispatchEvent(new Event("visibilitychange"));
  }, shown);
}

/**
 * Rule 11 on `agent`'s page: drops its stream while the agent doesn't answer, lets the agent
 * answer again, then hides the tab for STALE_MS on the page's clock, the agent changing
 * meanwhile, and shows it. Returns its findings.
 */
export async function checkStale(page, agent) {
  const states = countRequests(page, "/api/state");
  // The page's clock runs as the real one, until the hidden tab's wait jumps it on.
  await page.clock.install();
  const live = await openLive(page, agent);

  const down = (url) => url.pathname === "/api/events" || url.pathname === "/api/state";
  await page.route(down, (route) => route.abort("connectionrefused"));
  await page.evaluate(() => window.__liveStream.drop());
  const lost = await viewWhen(page, (v) => v.banners.length > 0 && everyPart(v, (s) => LAST_SEEN.test(s)), 10000);

  await page.unroute(down);
  const back = await viewWhen(page, (v) => !v.banners.length && everyPart(v, (s) => LIVE.test(s)), 30000);

  await setShown(page, false);
  // The agent changes while the tab is hidden: a tab that missed nothing reads nothing again
  // as it is shown (#3182), and one that missed this reads the agent's state again.
  await agentAddSkill(agent, `hidden-tab-${Date.now()}`);
  await page.clock.fastForward(STALE_MS);
  const stale = await view(page);
  const readBefore = states.n;
  await setShown(page, true);
  const returned = await viewWhen(page, (v) => everyPart(v, (s) => JUST_NOW.test(s)), 15000);
  return staleFindings({ live, lost, back, stale, returned, refetched: states.n > readBefore });
}
