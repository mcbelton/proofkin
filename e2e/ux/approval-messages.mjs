// Settings › Merging › Ask code owners for approval, its Ask for approval…, the Work IQ card's
// Check a channel…, and the line on a pull request step's card (#4783), as the UX check walks them
// on the test agent. The test agent has no Work IQ and one repository, so what these screens read
// and send goes to routes of the check's own, in the shape src/ui/approval_messages.rs and
// src/ui/workiq.rs answer: nothing reaches Microsoft 365, and nothing is saved in the agent's
// profile. Every other request goes to the agent.
import { expect } from "@playwright/test";
import { serveTasks } from "./fixtures.mjs";

/** The window sizes the card and its dialogs are checked at: a laptop's and a phone's. */
export const APPROVAL_SIZES = [
  { width: 1366, height: 768 },
  { width: 390, height: 844 },
];

/** The card, its dialog and the Work IQ card's. */
export const CARD = '[data-setting="approval-messages"]';
export const DIALOG = "#approval-messages-dialog";
export const PEOPLE_DIALOG = "#approval-people-dialog";
export const CHANNEL_DIALOG = "#workiq-channel-dialog";

export const WEB = "github.com/acme/web";
export const SHOP = "corp.ghe.com/acme/shop";
const ME = "ada@contoso.com";

/** Markup in a name from Teams: the page shows it as text. */
export const MARKUP = '<img src="x" onerror="alert(1)"> <b>Releases</b>';

export const RELEASES = { team: "Payments", team_id: "t-payments", channel: "Releases", channel_id: "19:releases@thread.tacv2" };
/** A channel people outside the organization can read. */
export const PARTNERS = { team: "Payments", team_id: "t-payments", channel: "Partners", channel_id: "19:partners@thread.tacv2" };
const TEAMS = [{ id: "t-design", name: "Design" }, { id: "t-payments", name: "Payments" }];

/** What limits messages, in the agent's words. */
export const LIMITS = {
  away: "no connected peer has a folder of it now; these are offline and may have one: devbox",
  gone: "it isn't connected on this machine or any peer's: connect it first",
  budget: "the daily Work IQ budget of 100 calls is used up: raise it with `proofkin workiq budget --per-day <calls> --profile boss`, or wait until tomorrow",
};

export const NOT_HERE = "Only the owner at this machine may change messages to code owners or who those are, ask for an approval, leave a pull request out of them, stop its reminder or send a test: open Proofkin on the machine it runs on.";
export const OUTSIDERS = "Payments/Partners: people outside your organization can read this channel. Each message names pull requests, what they change and who can approve them.";
const NOT_KNOWN = "Whether your tenant's Work IQ policy and the channel's own settings let Proofkin post there isn't known until a message is posted.";

const WORKING_HOURS = "mon,tue,wed,thu,fri 09:00-17:00";

/** Who the owner confirmed: one with an address, and one without, whose name is markup. */
export const ANA = { host: "github.com", login: "ana", name: "Ana Silva", address: "ana@contoso.com", mentioned: true, why_not: null };
export const BEN = { host: "github.com", login: "ben", name: MARKUP, address: null, mentioned: false, why_not: "no address is confirmed for them" };

const words = (channel) => channel && [channel.team, channel.channel || channel.channel_id].filter(Boolean).join("/");

/** What the owner agrees to before messages reach more with `row`'s values, in the agent's words. */
export function agreement(row) {
  const whole = row.mention_channel ? " Each message mentions the whole channel, so Teams can notify everyone in it." : "";
  return [
    ...(row.channel ? [
      `Pull requests in ${row.repo} will post in ${row.channel_shown} as Ada Example (${ME}), without asking you about each.${whole}`,
      "Each message asks a pull request's code owners for their approval. It names the pull request, what it changes and who can approve it, everyone who can read the channel sees it, and it stays there until it is deleted in Teams.",
    ] : []),
    ...(row.mail ? [
      `Pull requests in ${row.repo} will send mail as Ada Example (${ME}), without asking you about each.`,
      "Each mail asks for the approval of pull requests. It names them, what they change and who can approve them. It goes only to those who can approve them and whose address you confirmed: at most 5 for each pull request, never its author, who pushed to it last or a team's members. A copy stays in your Sent Items, and a mail can't be taken back.",
    ] : []),
    ...(row.channel?.channel === "Partners" ? [`Warning: ${OUTSIDERS}`] : []),
    ...(row.channel ? [NOT_KNOWN] : []),
  ];
}

/** A repository as GET /api/approval-messages lists it, with `set` its own values (null or left
 * out: the default) and `limits` what stops its messages. */
export function repository(repo, {
  on = null, channel = null, mention_channel: mention = null, mail = null, remind = null, working_hours: hours = null,
} = {}, limits = []) {
  const [days, times, zone = null] = (hours ?? WORKING_HOURS).split(" ");
  const [from, until] = times.split("-");
  const origin = (value, fallback, set) => ({ value, source: set ? "set" : "default", level: "repository", fallback, modified: set && value !== fallback });
  const to = words(channel);
  const stops = on && !channel && !mail ? [...limits, "no Teams channel is set"] : limits;
  let shown = "Off: nothing is sent";
  const where = [to && `in ${to}`, mail && "by mail"].filter(Boolean);
  if (on) {
    shown = stops.length ? `On, but nothing is sent: ${stops[0]}`
      : `On, ${where.join(" and ")}: 90 of the 100 Work IQ calls a day are left today; whether the tenant's Work IQ policy allows it isn't known until the first message`;
  }
  return {
    repo, on: on ?? false, channel, channel_shown: to, mention_channel: mention ?? false, mail: mail ?? false,
    remind: remind ?? "off", working_hours: hours ?? WORKING_HOURS,
    working_hours_shown: zone ? hours : `${hours ?? WORKING_HOURS}, in the boss's time zone`,
    working_hours_parts: { days: days.split(","), from, to: until, zone },
    origins: {
      on: origin(on ?? false, false, on !== null),
      channel: origin(to, null, channel !== null),
      mention_channel: origin(mention ?? false, false, mention !== null),
      mail: origin(mail ?? false, false, mail !== null),
      remind: origin(remind ?? "off", "off", remind !== null),
      working_hours: origin(hours ?? WORKING_HOURS, WORKING_HOURS, hours !== null),
    },
    agents: limits.length ? [] : ["boss"], offline: limits.includes(LIMITS.away) ? ["devbox"] : [],
    sends: Boolean(on) && stops.length === 0, limits: stops, shown,
  };
}

/** Answers the card's requests from `fake.list` (what the card reads), or with `fake.refusal`, a
 * 400 in those words, once `fake.wait` (a promise) ends. A PUT changes the repository in the list,
 * as the agent does: one with which messages reach more is first answered 409 with what the owner
 * agrees to (`agreement`), until it comes with that, and `fake.saveRefusal` ({ error, field })
 * refuses any. `fake.saved` are the changes made or refused, and `fake.tests` the tests' bodies.
 * `fake.people` is what `routePeople` answers the dialog's questions about people from. */
export async function routeApprovalMessages(page, repos) {
  const fake = {
    list: { repos, can_change: true, why_not: null }, refusal: null, saveRefusal: null, wait: null, saved: [], tests: [],
    people: await routePeople(page),
  };
  const values = (row) => ({
    on: row.origins.on.source === "set" ? row.on : null, channel: row.channel,
    mention_channel: row.origins.mention_channel.source === "set" ? row.mention_channel : null,
    mail: row.origins.mail.source === "set" ? row.mail : null,
    remind: row.origins.remind.source === "set" ? row.remind : null,
    working_hours: row.origins.working_hours.source === "set" ? row.working_hours : null,
  });
  await page.route((url) => url.pathname === "/api/approval-messages", async (route) => {
    if (route.request().method() === "GET") {
      await fake.wait;
      return fake.refusal ? route.fulfill({ status: 400, json: { error: fake.refusal } }) : route.fulfill({ json: fake.list });
    }
    const { repo, agreed, ...change } = route.request().postDataJSON();
    const before = fake.list.repos.find((r) => r.repo === repo);
    const row = repository(repo, { ...values(before), ...change });
    const more = row.on && (!before.on || words(before.channel) !== words(row.channel) || (row.mention_channel && !before.mention_channel) || (row.mail && !before.mail));
    if (more && !fake.saveRefusal && JSON.stringify(agreed) !== JSON.stringify(agreement(row))) {
      const error = "nothing was changed, as messages would reach more than now and you haven't agreed to that";
      return route.fulfill({ status: 409, json: { error, agree: agreement(row) } });
    }
    fake.saved.push({ repo, ...change });
    if (fake.saveRefusal) return route.fulfill({ status: 400, json: fake.saveRefusal });
    fake.list = { ...fake.list, repos: fake.list.repos.map((r) => (r.repo === repo ? row : r)) };
    const checked = row.on && (change.on || change.channel);
    return route.fulfill({
      json: { ...row, warnings: checked && row.channel?.channel === "Partners" ? [OUTSIDERS] : [], unknown: checked && row.channel ? NOT_KNOWN : null },
    });
  });
  await page.route((url) => url.pathname === "/api/approval-messages/preview", (route) => {
    const { channel, mention_channel: mention, mail } = route.request().postDataJSON();
    const text = `${mention && channel ? `@${channel.channel} ` : ""}Hi Mona, could you approve acme/shop#101? <b>Keeps the cart</b> after a reload.`;
    return route.fulfill({ json: {
      html: `<p>${text}</p>`, text, to: words(channel), subject: mail ? "Approval needed: acme/web PR 101 (+1)" : null,
      note: "This is an example, and nothing was sent. Its pull requests and people are made up.",
    } });
  });
  await page.route((url) => url.pathname === "/api/approval-messages/test", (route) => {
    const body = route.request().postDataJSON();
    fake.tests.push(body);
    return route.fulfill({ json: {
      result: "sent", to: ME,
      line: `Sent to ${ME} only, as “Proofkin test: approval message for ${body.repo}”. Nothing was posted in the channel.`,
    } });
  });
  await page.route((url) => url.pathname === "/api/approval-messages/teams", (route) => route.fulfill({ json: { teams: TEAMS, more: false } }));
  await page.route((url) => /^\/api\/approval-messages\/teams\/[^/]+\/channels$/.test(url.pathname), (route) => route.fulfill({
    json: { channels: [PARTNERS, RELEASES].map((c) => ({ id: c.channel_id, name: c.channel })), more: false },
  }));
  return fake;
}

/** Answers who the code owners are: the people in `known`, counted against the logins and teams
 * CODEOWNERS names (`codeowners`, or why it can't be read as `unread`), once `wait` (a promise)
 * ends, or with `refusal`, a 400 in those words. A person is saved once the page sends back what
 * the owner agrees to, and `saveRefusal` ({ error, field }) refuses any. `saved` are the people
 * sent for good, and `removed` the logins removed. */
async function routePeople(page) {
  const fake = {
    known: [ANA, BEN], codeowners: { people: ["ana", "ben", "cy"], teams: ["@acme/core"] }, unread: null,
    wait: null, refusal: null, saveRefusal: null, saved: [], removed: [],
  };
  const owners = (repo) => {
    const none = { repo, people: 0, confirmed: 0, without_address: [], unconfirmed: [], teams: [], unread: null, text: "" };
    if (fake.unread) return { ...none, unread: fake.unread, text: `The CODEOWNERS of ${repo} couldn't be read: ${fake.unread}` };
    const { people, teams } = fake.codeowners;
    const found = people.map((login) => fake.known.find((person) => person.host === repo.split("/")[0] && person.login === login));
    return {
      ...none, people: people.length, teams, confirmed: found.filter(Boolean).length,
      without_address: found.filter((person) => person && !person.address).map((person) => person.login),
      unconfirmed: people.filter((_, i) => !found[i]),
    };
  };
  await page.route((url) => url.pathname === "/api/approval-messages/people", async (route) => {
    const method = route.request().method();
    const asked = new URL(route.request().url()).searchParams;
    if (method === "GET") {
      await fake.wait;
      if (fake.refusal) return route.fulfill({ status: 400, json: { error: fake.refusal } });
      return route.fulfill({ json: { people: fake.known, owners: owners(asked.get("repo")), can_change: true, why_not: null } });
    }
    const others = ({ host, login }) => fake.known.filter((person) => person.host !== host || person.login !== login);
    if (method === "DELETE") {
      const gone = { host: asked.get("host"), login: asked.get("login") };
      fake.removed.push(gone.login);
      fake.known = others(gone);
      return route.fulfill({ json: { removed: { ...gone, name: gone.login } } });
    }
    const { agreed, ...person } = route.request().postDataJSON();
    if (fake.saveRefusal) return route.fulfill({ status: 400, json: fake.saveRefusal });
    const agree = [`${person.login} on ${person.host} is ${person.name}, ${person.address
      ? `with the address ${person.address}: ${person.name} in your organization's directory. Messages to code owners in Teams mention them where they can approve, and go to them by mail in repositories where you turn mail on.`
      : "without an address: messages to code owners name them, but don't mention them."}`];
    if (JSON.stringify(agreed) !== JSON.stringify(agree)) {
      return route.fulfill({ status: 409, json: { error: "nothing was changed, as you haven't agreed to it", agree } });
    }
    fake.saved.push(person);
    const saved = { ...person, mentioned: Boolean(person.address), why_not: person.address ? null : BEN.why_not };
    fake.known = [...others(person), saved];
    return route.fulfill({ json: saved });
  });
  return fake;
}

/** Opens the card by its address, which gives its heading the focus. */
export async function openApprovalMessages(page) {
  await page.evaluate(() => { location.hash = "#settings/merging/approval-messages"; });
  await expect(page.locator("#setting-approval-messages-h")).toBeFocused();
}

/** Reads the card's list again, as a change elsewhere has it read. */
export async function readAgain(page) {
  await page.evaluate(() => loadApprovalMessages());
}

/** `repo`'s row. */
export function approvalRow(page, repo) {
  return page.locator(`#approval-messages li[data-repo="${repo}"]`);
}

/** The step whose card says what became of its pull request's message, and its line there. */
const STEP = 990000;
export const STEP_CARD = `#task-${STEP}`;
export const PULL = 7;
export const TEAMS_LINK = "https://teams.microsoft.com/l/message/19%3Areleases/1";

/** What GET /api/approval-messages/pull says of a pull request, by state, in the agent's words
 * (src/approval_messages/desk.rs). */
export function pullCards(now = Date.now()) {
  const why = `the approval message can't be written: for PR ${PULL}, who can approve it is missing: name someone else who may approve its files in the repository's CODEOWNERS`;
  return {
    none: { state: "none" },
    waiting: { state: "waiting", at_ms: now + 300_000, to: "Payments/Releases", text: "Waiting to send: it asks for approval in Payments/Releases." },
    sending: { state: "sending", text: "The message is being sent." },
    sent: {
      state: "sent", at_ms: now - 60_000, to: `Payments/${MARKUP}`, link: TEAMS_LINK, people: ["Ana Silva", "Ben Okafor"],
      text: `Sent: asked Ana Silva and Ben Okafor for approval in Payments/${MARKUP}.`,
    },
    cantSend: { state: "cant-send", why, text: `Can't send: ${why}.` },
    unsure: { state: "may-have-been-sent", at_ms: now - 60_000, text: "May have been sent: Work IQ gave no answer. Look in Payments/Releases before asking again: Proofkin doesn't send it again." },
    unreported: { state: "unreported", text: "Its worker runs an older release of Proofkin that doesn't report when only an approval is missing, so no message asks for one: upgrade it." },
    leftOut: { state: "left-out", text: "Left out: no message asks for this approval." },
  };
}

/** What the card says of the reminder a sent message has, by state, in the agent's words; `by` is
 * " by mail" for a mail's. */
export function reminders(by = "", now = Date.now()) {
  const where = by ? "by mail" : `in Payments/${MARKUP}`;
  return {
    waiting: { state: "waiting", at_ms: now + 3 * 3_600_000, text: `Reminds them${by} once, unless the approval comes first.` },
    off: { state: "off", text: "No reminder follows: you stopped it." },
    sending: { state: "sending", text: "The reminder is being sent." },
    sent: { state: "sent", at_ms: now - 60_000, link: by ? null : TEAMS_LINK, text: `Sent: reminded Ana Silva of the approval ${where}.` },
    cantSend: { state: "cant-send", text: `Can't send the reminder${by}: ${LIMITS.budget}.` },
    unsure: {
      state: "may-have-been-sent", at_ms: now - 60_000,
      text: `The reminder may have been sent${by}: Work IQ gave no answer. Look in ${by ? "your Sent Items" : "Payments/Releases"} before asking again: Proofkin doesn't send it again.`,
    },
  };
}

/** A message sent in the channel and by mail, which left one person out for having no address,
 * with the reminder in `state` for both. */
export function mailedCard(state) {
  const { sent } = pullCards();
  return {
    ...sent, reminder: reminders()[state],
    mail: {
      state: "sent", at_ms: sent.at_ms, to: "mail to Ana Silva", people: ["Ana Silva"],
      left_out: [{ name: MARKUP, why: BEN.why_not }], reminder: reminders(" by mail")[state],
      text: `Sent: asked Ana Silva for approval by mail. Not mailed: ${MARKUP} (${BEN.why_not}).`,
    },
  };
}

/** Opens Tasks at the card of a plan's running pull request step, whose message is `card`. The
 * step is the check's own, not the agent's. `fake.card` is what the next read answers,
 * `fake.refusal` (a 403 in those words) refuses to leave it out or to stop its reminder, and
 * `fake.left` and `fake.stopped` are the bodies sent for each. */
export async function openApprovalStep(page, card) {
  const fake = { card, refusal: null, left: [], stopped: [] };
  const url = `https://${WEB}/pull/${PULL}`;
  await page.route((at) => at.pathname === "/api/approval-messages/pull", (route) => {
    const asked = new URL(route.request().url()).searchParams;
    expect([asked.get("repo"), asked.get("number")]).toEqual([WEB, String(PULL)]);
    return route.fulfill({ json: fake.card });
  });
  await page.route((at) => at.pathname === "/api/approval-messages/leave-out", (route) => {
    fake.left.push(route.request().postDataJSON());
    if (fake.refusal) return route.fulfill({ status: 403, json: { error: fake.refusal } });
    fake.card = pullCards().leftOut;
    return route.fulfill({ json: fake.card });
  });
  await page.route((at) => at.pathname === "/api/approval-messages/dont-remind", (route) => {
    fake.stopped.push(route.request().postDataJSON());
    if (fake.refusal) return route.fulfill({ status: 403, json: { error: fake.refusal } });
    const { off } = reminders();
    fake.card = { ...fake.card, reminder: off, ...(fake.card.mail ? { mail: { ...fake.card.mail, reminder: off } } : {}) };
    return route.fulfill({ json: fake.card });
  });
  await serveTasks(page, [{
    id: STEP, plan: STEP / 100, step: "ship", status: "running", target: "boss:web", after: [], provider: "copilot",
    title: "Keep the cart after a reload", prompt: "Keep the cart after a reload.", pull_request: true,
    started_ms: Date.now() - 600_000,
    progress: {
      phase: "pull_request", waiting: "person", text: `pull request #${PULL}: waiting for an approval (${url})`,
      pull: { number: PULL, url }, approval: { needed: { number: PULL, url, head: "a1b2c3", title: "Keep the cart" } },
    },
  }]);
  await page.reload();
  await expect(page.locator("#me-name")).toHaveText("boss");
  const tab = page.locator("#tasks-pane-tab");
  if (await tab.isVisible()) await tab.click();
  const toggle = page.locator("#tasks-pane .pane-toggle");
  if ((await toggle.isVisible()) && (await toggle.getAttribute("aria-expanded")) === "false") await toggle.click();
  await page.locator(STEP_CARD).scrollIntoViewIfNeeded();
  await expect(page.locator(STEP_CARD)).toBeVisible();
  return fake;
}

/** Ask for approval…'s dialog, and the pull request its previews ask for. */
export const ASK_DIALOG = "#approval-ask-dialog";
export const ASK_LINK = `https://${WEB}/pull/${PULL}`;

/** What POST /api/approval-messages/ask says of a message that is ready, with `more` instead, in
 * the shape of src/approval_messages/ask.rs: one pull request left out, one earlier message, a
 * warning, and markup in the names and the text. */
export function askPreview(more = {}) {
  const { sent } = pullCards();
  return {
    id: "preview-1", repo: WEB, to: "Payments/Releases", posts_as: `Ada Example (${ME})`, mentions_channel: false,
    html: "<p>Could you approve?</p>", text: `Hi Ana, could you approve acme/web#${PULL}? <b>Keeps the cart</b> after a reload.`,
    pulls: [{ number: PULL, url: ASK_LINK, people: ["Ana Silva", MARKUP] }],
    not_ready: [{ number: 8, url: `https://${WEB}/pull/8`, why: "the required check build <b>failed</b>" }],
    earlier: [{ ...sent, pulls: [PULL] }], warnings: [OUTSIDERS], ...more,
  };
}

/** The mail beside that message, in the same shape: to one person, with two left out. */
export function askMail() {
  return {
    to: [{ name: "Ana Silva", address: "ana@contoso.com" }],
    left_out: [{ name: MARKUP, why: "you haven't confirmed who they are" }, { name: "Dana Reyes", why: "opened the pull request" }],
    why_not: null, subject: `Approval needed: acme/web PR ${PULL}`, html: "<p>Could you approve?</p>",
    text: `Could you approve acme/web PR ${PULL}? <b>Keeps the cart</b> after a reload.`, pulls: [PULL],
  };
}

/** The answer when no pull request is ready: there is no message. */
export function askNothingReady() {
  return askPreview({ id: null, html: null, text: null, pulls: [], earlier: [], warnings: [] });
}

/** Answers Ask for approval…: a lookup with `fake.preview`, or with `fake.refusal` ({ error,
 * field }) a 400, once `fake.wait` (a promise) ends; Send, once `fake.sends` (a promise) ends, with
 * `fake.outcome`, or with `fake.sendRefusal` a 400 in those words, or no answer at all while both
 * are null. `fake.asked` and `fake.confirmed` are the bodies sent. */
export async function routeApprovalAsk(page, preview = askPreview()) {
  const fake = { preview, refusal: null, wait: null, outcome: null, sendRefusal: null, sends: null, asked: [], confirmed: [] };
  await page.route((url) => url.pathname === "/api/approval-messages/ask", async (route) => {
    fake.asked.push(route.request().postDataJSON());
    await fake.wait;
    return fake.refusal ? route.fulfill({ status: 400, json: fake.refusal }) : route.fulfill({ json: fake.preview });
  });
  await page.route((url) => url.pathname === "/api/approval-messages/ask/confirm", async (route) => {
    fake.confirmed.push(route.request().postDataJSON());
    await fake.sends;
    if (fake.sendRefusal) return route.fulfill({ status: 400, json: { error: fake.sendRefusal } });
    return fake.outcome ? route.fulfill({ json: fake.outcome }) : route.abort("connectionreset");
  });
  return fake;
}

/** Reads the step's message again, as the agent's event has it read. */
export async function readStepAgain(page) {
  await page.evaluate(() => approvalCardsRead());
}

/** Answers the Work IQ card as signed in with an account of its own, and its check of a channel:
 * the message it would post, and a post with `result` and `line`. Returns the bodies sent, by
 * step. */
export async function routeChannelCheck(page, { result, line }) {
  const sent = { shown: [], posted: [] };
  const marker = "p2p-0123456789ab";
  await page.route((url) => url.pathname === "/api/workiq", (route) => route.fulfill({ json: {
    own: true, signed_in: true, holder: "boss", profile: "boss", hint: "proofkin auth login workiq --profile boss",
    line: `${ME} through the Work IQ CLI`, changes: false, notices_line: null, usage: { today: 3, per_day: 100, per_run: 10 },
  } }));
  await page.route((url) => url.pathname === "/api/workiq/channel-check", (route) => {
    sent.shown.push(route.request().postDataJSON());
    return route.fulfill({ json: {
      marker, account: ME, ...RELEASES,
      text: `Proofkin live write check ${marker}: this is only a check, which the person it is from runs by hand, that Proofkin can post in this channel through Work IQ. There is nothing to do, and it can be deleted.`,
      body: {}, unknown: "Whether your tenant's Work IQ policy lets it through. Only a real post shows it.",
    } });
  });
  await page.route((url) => url.pathname === "/api/workiq/channel-check/post", (route) => {
    sent.posted.push(route.request().postDataJSON());
    return route.fulfill({ json: { marker, account: ME, team: "Payments", channel: "Releases", result, line } });
  });
  return { sent, marker };
}

/** Opens Settings at the Work IQ card, read again so that it is the routes' own. */
export async function openWorkiqCard(page) {
  await page.evaluate(() => { location.hash = "#settings/workiq"; });
  await page.evaluate(() => loadWorkiq());
  await expect(page.getByRole("button", { name: "Check a channel…", exact: true })).toBeVisible();
}
