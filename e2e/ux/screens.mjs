// The screens and dialogs the UX check opens on the test agent, each with the element its
// checks run on (`root`), how a person gets there, and any assertions of its own (`measure`,
// run in the page on its root). A screen may name its own window `sizes` (else the check's), and
// with `axe: "all"` fails on every issue axe finds, not only the serious ones. A screen's `watch`
// runs before it opens, given the page and the test agent, and returns `failures()`, findings
// of its own once it is open (rule 12, ux/untrusted.mjs). A screen with `stale` refuses an
// approval as changed on purpose, and fails if none was (rule 14, ux/stale-approvals.mjs). With
// `agent: "squads"`, it opens on a test agent of its own whose squads file has New from an idea's
// long squad (fixtures.mjs). `plans` are the test agent's plan ids (seed.mjs): the running
// plan and the one-row plan; `conversations` its chat conversations' ids: the Ask an agent one,
// the private one and the archived one; `runs` the ids of the earlier runs whose ledgers it has
// (seed.mjs, runLedgers): the flagged one, the older one and the broken one.
import { expect } from "@playwright/test";
import { machineReadings } from "./readings.mjs";
import { aboutLayout, sessionRow } from "./develop.mjs";
import { branchRow, tableHeaders } from "./documents.mjs";
import { graphFit } from "./plan-graph.mjs";
import { tableFit } from "./plan-table.mjs";
import { NEXT_STEPS, openNextSteps } from "./chat-actions.mjs";
import { MEMORY, memoryItem, openMemory } from "./chat-memory.mjs";
import { STANDIN_TRIAL, longPollHistory, pollsFolded, standinLayout } from "./standin.mjs";
import { boardItemsFlow } from "./board-items.mjs";
import { NO_LEDGERS, openRunStats, runCard, runDay } from "./run-stats.mjs";
import { PAGED, servePages } from "./pages.mjs";
import { CARD_PLAN, planCardForm, serveCardPlan } from "./fixtures.mjs";
import { IDEA_SIZES, ideaLayout, openIdeaFilled } from "./idea.mjs";
import { LONG_PLAN, PLAN_EDITOR_SIZES, PLAN_EDITOR_VIEWS, openPlanEditor, planEditorFooter } from "./plan-editor.mjs";
import { handlerLayout, openHandlerChecked, openHandlerRefused } from "./inbox-handler.mjs";
import { openLongInbox } from "./inbox-long.mjs";
import { openStaleSignOff, openStandingList } from "./inbox-standing.mjs";
import { watchUntrusted } from "./untrusted.mjs";
import { UNTRUSTED } from "../agent/seed.mjs";

/** Shows one of the page's panes: at narrow widths its tab, else the pane opened if folded. */
async function showPane(page, tab, pane) {
  const tabButton = page.locator(tab);
  if (await tabButton.isVisible()) await tabButton.click();
  const toggle = page.locator(`${pane} .pane-toggle`);
  if ((await toggle.isVisible()) && (await toggle.getAttribute("aria-expanded")) === "false") await toggle.click();
  await expect(page.locator(pane)).toBeVisible();
}

const goTo = (page, hash) => page.evaluate((h) => { location.hash = h; }, hash);

async function openSettings(page, id) {
  await goTo(page, `#settings/${id}`);
  await expect(page.locator(`#settings-${id}`)).toBeVisible();
  await expect(page.locator(`#settings-${id}-h`)).toBeVisible();
}

/** Opens the Stand-in dialog from Settings › Stand-in on its tab `tab` (#1849), once its pickers
 * say what they offer, or why they can't, so nothing moves while the check measures. */
async function openStandin(page, tab = "general") {
  await openSettings(page, "standin");
  await page.locator("#standin-open").click();
  await expect(page.locator("#standin-dialog")).toBeVisible();
  if (tab !== "general") await page.locator(`#standin-tab-${tab}`).click();
  await expect(page.locator(`#standin-panel-${tab}`)).toBeVisible();
  await expect(page.locator("#standin-model-hint")).not.toContainText("Listing", { timeout: 30000 });
}

async function openTasks(page, plans) {
  await showPane(page, "#tasks-pane-tab", "#tasks-pane");
  await expect(page.locator(`#plan-graph-btn-${plans.running}`)).toBeVisible();
}

/** Scrolls `card`'s head to the middle, its steps under it in view, where alone their lines are
 * drawn. Scrolled to its steps, the pane's sticky head may cover part of the card's buttons. */
const showCard = (card) => card.locator(".plan-head").evaluate((head) => head.scrollIntoView({ block: "center" }));

/** Opens CARD_PLAN's card in Tasks (#4825), its steps in their order. */
async function openCardPlan(page, plans) {
  await serveCardPlan(page);
  await openTasks(page, plans);
  const card = page.locator(`#plan-${CARD_PLAN.id}`);
  await expect(card.locator(".step-chip > .mono")).toHaveText(CARD_PLAN.listed.map(([step]) => step));
  await showCard(card);
  return card;
}

/** Opens the Inbox's page (#3523) at its address `hash` (#inbox, or #inbox/<request>). */
async function openInbox(page, hash = "#inbox") {
  await goTo(page, hash);
  await expect(page.locator("#inbox-page")).toBeVisible();
  await expect(page.locator("#inbox-panel")).toBeVisible();
}

async function openGraph(page, plan) {
  await page.locator(`#plan-graph-btn-${plan}`).click();
  await expect(page.locator("#graph-dialog")).toBeVisible();
  await expect(page.locator("#graph-dialog-graph svg").first()).toBeVisible();
}

const SETTINGS = [
  ["agent", "This agent"],
  ["peers", "Peers and allowlist"],
  ["folders", "Shared folders and checks"],
  ["models", "Models and providers"],
  ["github", "GitHub and the tracker"],
  ["workiq", "Work IQ and notices"],
  ["inbox", "Inbox"],
  ["standin", "Stand-in"],
  ["workers", "Digital workers and the factory"],
  ["access", "Remote access"],
  ["tools", "Tools and MCP servers"],
  ["chat", "Chat"],
  ["data", "Data and retention"],
];

/** Get started's Set up more: each capability, the page its guided steps lead through (a
 * Settings section, or the main page), and a step of them to do there with what it does: focus
 * moves to a control of that page, or the control's own dialog opens (and is closed again). */
const SET_UP_MORE = [
  { id: "workiq", name: "Work IQ and Microsoft 365", page: "#settings-workiq" },
  {
    // The test agent's stand-in has its topic (seed.mjs), so Set it up is done: Try a question…
    // opens the dialog.
    id: "standin", name: "Stand-in", page: "#settings-standin",
    step: { n: 4, opens: "#standin-dialog" },
  },
  { id: "workers", name: "Digital workers", page: "#settings-workers", step: { n: 2, focus: "#worker-list" } },
  { id: "mcp", name: "MCP servers", page: "#settings-tools", step: { n: 2, focus: "#facts-shares" } },
  { id: "access", name: "Remote access", page: "#settings-access" },
  { id: "approvals", name: "Peer approvals", page: "#settings-agent", step: { n: 2, focus: "#peer-reviews-repo" } },
  { id: "schedules", name: "Schedules", page: "#feed", step: { n: 1, checked: '#composer [data-mode="plan"]' } },
  { id: "conventions", name: "Plan conventions", page: "#settings-folders", step: { n: 3, focus: "#facts-shares" } },
];

async function openSetUpMore(page) {
  await goTo(page, "#start");
  await expect(page.locator("#start")).toBeVisible();
  await expect(page.locator("#start-more > li")).toHaveCount(SET_UP_MORE.length);
  // Every capability's settings have loaded: none still says it's reading them.
  await expect(page.locator('#start-more > li[data-done="unknown"]')).toHaveCount(0, { timeout: 15000 });
}

/** Opens capability `cap`'s guided steps from Set up more, and does its step, if it has one. */
async function openGuide(page, cap) {
  await openSetUpMore(page);
  await page.locator(`#start-more-${cap.id}-open`).click();
  const guide = page.locator("#setup-guide");
  await expect(guide).toBeVisible();
  await expect(page.locator("#setup-guide-h")).toHaveText(`Set up ${cap.name}`);
  await expect(page.locator("#setup-guide-h")).toBeFocused();
  await expect(page.locator("#start")).toBeHidden();
  await expect(page.locator(cap.page)).toBeVisible();
  await expect(page.locator("#setup-guide-steps > li").first()).toBeVisible();
  await expect(guide.getByRole("link", { name: "Back to Get started" })).toBeVisible();
  const step = cap.step;
  if (!step) return;
  await page.locator(`#setup-guide-${cap.id}-${step.n}-go`).click();
  if (step.focus) await expect(page.locator(step.focus)).toBeFocused();
  if (step.checked) await expect(page.locator(step.checked)).toHaveAttribute("aria-checked", "true");
  if (step.opens) {
    await expect(page.locator(step.opens)).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.locator(step.opens)).toBeHidden();
  }
  await expect(guide).toBeVisible();
}

export const SCREENS = [
  {
    name: "Conversation",
    root: "body",
    open: async (page) => {
      await expect(page.locator("#feed")).toBeVisible();
      await expect(page.locator("#composer")).toBeVisible();
    },
  },
  {
    name: "Conversations",
    root: "#main",
    open: async (page, { conversations }) => {
      // Chat lists its kept conversations beside the conversation (#1744): the Ask an agent one,
      // its answer coming, opens with its question running.
      const list = page.locator("#chat-list");
      await expect(list).toBeVisible();
      await expect(list.locator(`[data-conversation="${conversations.private}"]`)).toBeVisible();
      await list.locator(`[data-conversation="${conversations.ask}"] .chat-item-open`).click();
      await expect(page.locator("#ask-feed")).toBeVisible();
      await expect(page.locator("#ask-feed .ask-turn")).toHaveCount(1);
      await expect(page.locator("#ask-feed .ask-status")).toBeVisible();
      await expect(page.locator(`[data-conversation="${conversations.ask}"] .chat-item-open`)).toHaveAttribute("aria-current", "true");
    },
  },
  {
    name: "Archived conversation",
    root: "#main",
    open: async (page, { conversations }) => {
      // An archived one, from the list's archived conversations: read, and restored to go on.
      await page.locator("#chat-archived").click();
      await expect(page.locator("#chat-shelf")).toBeVisible();
      await page.locator(`#chat-shelf-list [data-conversation="${conversations.archived}"] .chat-item-open`).click();
      await expect(page.locator("#private-feed")).toBeVisible();
      await expect(page.locator("#private-feed .msg")).toHaveCount(1);
      await expect(page.locator("#chat-audience")).toContainText("This conversation is archived");
      await expect(page.locator("#send-btn")).toBeDisabled();
    },
  },
  {
    name: "Next steps in Microsoft 365",
    root: "#main",
    // Rule 14: its Send of a draft edited elsewhere is refused as changed.
    stale: true,
    open: async (page) => {
      // Under an Ask an agent conversation's answers, the next steps in Microsoft 365 they point
      // to (#1745, e2e/ux/chat-actions.mjs): a card in each state, one with a recipient that
      // neither the question nor the answer names.
      await openNextSteps(page);
      const card = (key) => page.locator(`#ask-feed [data-chat-action="${NEXT_STEPS[key]}"]`);
      await expect(page.locator("#ask-feed .chat-action")).toHaveCount(10);
      const shown = {
        draft: "draft", making: "making", done: "done", refused: "refused", failed: "failed",
        unavailable: "unavailable", flagged: "draft", uncertain: "uncertain", reminder: "draft",
      };
      for (const [key, state] of Object.entries(shown)) await expect(card(key)).toHaveAttribute("data-state", state);
      await expect(card("flagged").locator(".chat-action-flag")).toBeVisible();
      await expect(card("done").locator(".chat-action-said a")).toBeVisible();
      // The meeting and the mail a step acts on, as the agent read them.
      await expect(card("making").locator(".chat-action-change")).toContainText("Launch review");
      await expect(card("resign").locator(".chat-action-change")).toContainText("RE: Budget for Friday");
      await expect(card("unavailable").locator(`#chat-action-${NEXT_STEPS.unavailable}-make`)).toBeDisabled();
      // Edited after its sign-off: Send on a draft changed since its card showed it sends nothing,
      // and its card asks for a new sign-off of the draft as it is now.
      await page.locator(`#chat-action-${NEXT_STEPS.resign}-make`).click();
      await expect(card("resign")).toHaveAttribute("data-state", "changed");
      await expect(page.locator(`#chat-action-${NEXT_STEPS.resign}-error`)).toContainText("Changed since you looked — review again");
      await expect(page.locator(`#chat-action-${NEXT_STEPS.resign}-error`)).toContainText("changed since its card showed it");
      await expect(page.locator(`#chat-action-${NEXT_STEPS.resign}-make`)).toBeEnabled();
    },
  },
  {
    name: "Next steps in Microsoft 365: editing a draft",
    root: "#main",
    open: async (page) => {
      // A mail's draft edited in its card: its recipients, subject and words, Cancel and Save draft.
      await openNextSteps(page);
      await page.locator(`#chat-action-${NEXT_STEPS.flagged}-edit`).click();
      await expect(page.locator(`#chat-action-${NEXT_STEPS.flagged}-form`)).toBeVisible();
      await expect(page.locator(`#chat-action-${NEXT_STEPS.flagged}-to`)).toBeFocused();
      await expect(page.locator(`#chat-action-${NEXT_STEPS.flagged}-save`)).toHaveText("Save draft");
    },
  },
  {
    name: "Next steps in Microsoft 365: a reminder made a meeting",
    root: "#main",
    open: async (page) => {
      // From the keyboard, a reminder's draft made a meeting (#4261): its card asks who to invite,
      // with the focus there, and can't be signed off until it has an attendee.
      await openNextSteps(page);
      const part = (name) => page.locator(`#chat-action-${NEXT_STEPS.reminder}-${name}`);
      await expect(part("switch")).toHaveText("Make it a meeting");
      await part("switch").press("Enter");
      await expect(part("invite")).toBeFocused();
      await expect(part("switch")).toHaveText("Make it a reminder");
      await expect(part("said")).toContainText("needs an attendee");
      await expect(part("words")).toContainText("Agenda:");
      await expect(part("make")).toBeDisabled();
    },
  },
  {
    name: "What this conversation remembers",
    root: "#main",
    open: async (page) => {
      // Beside a long Ask an agent conversation, what it remembers (#2067, e2e/ux/chat-memory.mjs),
      // shown with What it remembers: its items, one pinned, one resolved, one from labeled Microsoft
      // 365 content, each linking to the turns it comes from. A link shows its turn, focused and
      // framed.
      await openMemory(page);
      const goal = memoryItem(page, "i1");
      await expect(goal.locator(".chat-memory-from")).toHaveText("From “Which room is free for the launch review on Thursday?”");
      await expect(memoryItem(page, "i2").locator(".chat-memory-item-top")).toContainText("Pinned");
      await expect(memoryItem(page, "i6").locator(".chat-memory-item-top")).toContainText("Resolved");
      await expect(memoryItem(page, "i7").locator(".chat-memory-labels")).toHaveText("Microsoft 365 content labeled General");
      await expect(page.locator("#chat-memory-forgotten-toggle")).toHaveText("Show forgotten items (1)");
      await goal.locator(".chat-memory-from button").click();
      const turn = page.locator(`#ask-turn-${MEMORY.firstTask}`);
      await expect(turn).toBeFocused();
      await expect(turn).toHaveAttribute("data-cited", "true");
    },
  },
  {
    name: "What this conversation remembers: editing an item",
    root: "#main",
    open: async (page) => {
      // An item edited in its place (#2067): its words, saved with Enter, show marked Edited; the
      // next one's form open, its words focused, with its kind, Cancel and Save item.
      await openMemory(page);
      const room = memoryItem(page, "i2");
      await room.getByRole("button", { name: "Edit", exact: true }).click();
      const words = page.locator("#chat-memory-i2-text");
      await expect(words).toBeFocused();
      await words.fill("Book Room 4 for the review and the coffee");
      await words.press("Enter");
      await expect(room.locator(".chat-memory-text")).toHaveText("Book Room 4 for the review and the coffee");
      await expect(room.locator(".chat-memory-item-top")).toContainText("Edited");
      await expect(room.getByRole("button", { name: "Edit", exact: true })).toBeFocused();
      const goal = memoryItem(page, "i1");
      await goal.getByRole("button", { name: "Edit", exact: true }).click();
      await expect(page.locator("#chat-memory-i1-text")).toBeFocused();
      await expect(page.locator("#chat-memory-i1-kind")).toHaveValue("goal");
      await expect(goal.locator('button[type="submit"]')).toHaveText("Save item");
    },
  },
  {
    name: "What this conversation remembers: pinned and forgotten items",
    root: "#main",
    open: async (page) => {
      // Pin, pressed while pinned; Forget takes an item out of every question, a line offering to
      // restore it; the forgotten items, shown on request, each restored as it was (#2067).
      await openMemory(page);
      const goal = memoryItem(page, "i1");
      await goal.getByRole("button", { name: "Pin", exact: true }).click();
      await expect(goal.getByRole("button", { name: "Unpin", exact: true })).toHaveAttribute("aria-pressed", "true");
      await memoryItem(page, "i3").getByRole("button", { name: "Forget", exact: true }).click();
      await expect(memoryItem(page, "i3")).toHaveCount(0);
      await expect(page.locator("#chat-memory-undo")).toContainText("“The review starts at 3 PM” forgotten: no question takes it now.");
      await expect(page.locator("#chat-memory-undo button")).toBeFocused();
      await page.locator("#chat-memory-forgotten-toggle").click();
      const forgotten = page.locator("#chat-memory-forgotten-list .chat-memory-item");
      await expect(forgotten).toHaveCount(2);
      await page.locator('#chat-memory-forgotten-list [data-memory-item="i9"]').getByRole("button", { name: "Restore" }).click();
      await expect(memoryItem(page, "i9")).toBeVisible();
      await expect(forgotten).toHaveCount(1);
    },
  },
  {
    name: "What this conversation remembers: an answer marked as a correction",
    root: "#main",
    open: async (page) => {
      // While the panel shows, each answer offers Mark as correction (#2067). Marked, the panel says
      // the next update reads its turn again; once that update ends, which the agent says on its
      // live stream (here, the routes' update ends and the page gets the agent's event), the item
      // it corrected shows its new words, marked Correction.
      const served = await openMemory(page);
      const mark = page.locator(`#ask-correction-${MEMORY.correctionTask}`);
      await expect(mark).toHaveText("Mark as correction");
      await mark.click();
      await expect(mark).toHaveText("Unmark correction");
      await expect(mark).toHaveAttribute("aria-pressed", "true");
      await expect(page.locator("#chat-memory-status")).toContainText("Updating from the latest answers…");
      await expect(page.locator(`#chat-memory-corrections [data-correction="${MEMORY.correctionAnswer}"]`))
        .toContainText("The next update reads it again.");
      served.finishUpdate();
      await page.evaluate((conversation) => window.applyEvent({ type: "chat-memory", conversation }), MEMORY.conversation);
      const fact = memoryItem(page, "i3");
      await expect(fact.locator(".chat-memory-text")).toHaveText("The review starts at 4 PM, not 3 PM");
      await expect(fact.locator(".chat-memory-item-top")).toContainText("Correction");
      await expect(page.locator("#chat-memory-status")).not.toContainText("Updating");
    },
  },
  {
    name: "What this conversation remembers: Keep this",
    root: "#main",
    open: async (page) => {
      // At the end of a long conversation its corrections and procedures are offered to keep, and
      // none is kept until the owner chooses where (#2067). Kept as a decision, its offer goes and
      // the item says where it went. Keep this on an item of labeled Microsoft 365 content: in a
      // topic kept private, as the owner's decisions carry no label.
      const served = await openMemory(page);
      const offer = page.locator("#chat-memory-offer");
      await expect(offer).toBeVisible();
      await expect(offer.locator(".chat-memory-offered")).toHaveCount(3);
      expect(served.remembered.kept).toEqual([]);
      const demo = offer.locator('[data-memory-offer="i8"]');
      await expect(demo).toContainText("A correction you marked");
      await demo.getByRole("button", { name: "Keep this…" }).click();
      await expect(page.locator("#chat-memory-offer-i8-to-decisions")).toBeChecked();
      expect(served.remembered.kept).toEqual([]);
      await demo.getByRole("button", { name: "Keep as a decision" }).click();
      await expect(offer.locator('[data-memory-offer="i8"]')).toHaveCount(0);
      await expect(memoryItem(page, "i8").locator(".chat-memory-item-top")).toContainText("Kept in your decisions");
      expect(served.remembered.kept).toEqual([{ item: "i8", to: "decisions" }]);
      const budget = memoryItem(page, "i7");
      await budget.getByRole("button", { name: "Keep this…" }).click();
      await expect(page.locator("#chat-memory-i7-to-decisions")).toBeDisabled();
      await expect(page.locator("#chat-memory-i7-private")).toBeChecked();
      await page.locator("#chat-memory-i7-topic").fill("launch-notes");
      await expect(budget.getByRole("button", { name: "Keep in topic" })).toBeEnabled();
    },
  },
  {
    name: "Peers pane",
    root: "#peers-pane",
    measure: machineReadings,
    open: async (page) => {
      await showPane(page, "#peers-pane-tab", "#peers-pane");
      // Five peers online, in their machines' columns (the offline one isn't listed).
      await expect(page.locator("#peer-list li.peer").nth(4)).toBeVisible();
      // The machines' readings and their last hour, which the readings assertion measures.
      await expect(page.locator("#peers-pane .chart-said").first()).toBeVisible();
    },
  },
  {
    name: "Lead",
    root: "#main",
    measure: sessionRow,
    open: async (page) => {
      // The composer's Lead tab (#1815), found by its name: none of the tab, its tooltip and its
      // pane's heading says Develop.
      const tab = page.getByRole("radio", { name: /^Lead( \(needs you\))?$/ });
      await expect(tab).toHaveAttribute("data-mode", "develop");
      await expect(page.getByRole("radio", { name: /Develop/ })).toHaveCount(0);
      await expect(tab).not.toHaveAttribute("title", /Develop/);
      await tab.click();
      await expect(page.locator("#develop-view")).toBeVisible();
      await expect(page.getByRole("region", { name: "Lead", exact: true })).toBeVisible();
      await expect(page.locator("#develop-h")).toHaveText("Lead");
      await page.locator("#develop-sessions .develop-item-open").first().click();
      await expect(page.locator("#develop-feed")).toBeVisible();
      // The open session's settings, folded into their summary line.
      await expect(page.locator("#develop-summary-text")).toBeVisible();
    },
  },
  {
    name: "Lead: About",
    root: "#main",
    measure: aboutLayout,
    open: async (page) => {
      // Lead's help under About, open (#1849): its summary, then a section card each for what a
      // lead does, where it runs, its changes and its follow-through, in short bullets.
      await page.getByRole("radio", { name: /^Lead( \(needs you\))?$/ }).click();
      await page.locator("#develop-sessions .develop-item-open").first().click();
      await expect(page.locator("#develop-summary-text")).toBeVisible();
      const about = page.locator("#develop-about");
      await about.locator("summary").click();
      await expect(about.locator(".develop-about-summary")).toBeVisible();
      await expect(about.locator("section.form-section")).toHaveCount(4);
      // Shown from its top: the message box scrolls in itself.
      await page.locator("#composer").evaluate((composer) => { composer.scrollTop = 0; });
    },
  },
  {
    name: "Tasks",
    root: "#tasks-pane",
    open: async (page, { plans }) => {
      await openTasks(page, plans);
      await expect(page.locator(`#plan-${plans.oneRow}`)).toBeVisible();
    },
  },
  {
    name: "Tasks: a plan's card, its lines",
    root: `#plan-${CARD_PLAN.id}`,
    measure: planCardForm,
    sizes: [{ width: 1024, height: 768 }, { width: 1440, height: 900 }],
    open: async (page, { plans }) => {
      // A card with room for its columns (#4825) joins its steps by lines, a path for each state:
      // under the chat at 1024 px, and in the Tasks pane maximized at 1440.
      const card = await openCardPlan(page, plans);
      if (page.viewportSize().width > 1024) {
        await page.locator("#tasks-pane-max").click();
        await showCard(card);
      }
      for (const state of ["done", "running", "waiting"]) {
        await expect(card.locator(`svg.plan-lines > .plan-line.${state}`)).toHaveCount(1);
      }
    },
  },
  {
    name: "Tasks: a plan's card, a list",
    root: `#plan-${CARD_PLAN.id}`,
    measure: planCardForm,
    sizes: [{ width: 390, height: 844 }, { width: 1440, height: 900 }],
    open: async (page, { plans }) => {
      // A narrow card (#4825), on a phone and in the Tasks pane as wide as it first is: its steps
      // from top to bottom, each with the steps it waits for in words, and no drawing.
      const card = await openCardPlan(page, plans);
      await expect(card.locator("svg.plan-lines")).toHaveCount(0);
      const words = await card.locator(".step-chip").evaluateAll((chips) =>
        chips.map((chip) => chip.getAttribute("data-after")?.replaceAll(String.fromCharCode(0x2060), "") ?? null));
      expect(words).toEqual(CARD_PLAN.listed.map(([, after]) => after));
    },
  },
  {
    name: "Tasks: Activity…",
    root: "#activity-dialog",
    sizes: [{ width: 1440, height: 900 }, { width: 390, height: 844 }],
    open: async (page, { plans }) => {
      // A step's activity log (#2783): its card shows its latest 3 events, newest last, and says
      // "moved by you" once at most; Activity… shows its whole log by attempt, the newest open
      // with its newest 20 lines and its earlier ones folded, the older folded to its summary.
      await openTasks(page, plans);
      const card = page.locator(`#plan-${plans.running} li.task`, {
        has: page.locator(".task-title", { hasText: "Step wire-passkey-sign-in" }),
      }).first();
      const latest = card.locator(".step-log-latest li");
      await expect(latest).toHaveCount(3, { timeout: 30000 });
      await expect(latest.last()).toContainText("edited src/login/passkey-button.tsx (+3/−1)");
      expect(((await card.innerText()).match(/moved by you/g) ?? []).length).toBeLessThanOrEqual(1);
      await card.locator("button[data-activity]").click();
      const dialog = page.locator("#activity-dialog");
      await expect(dialog).toBeVisible();
      await expect(page.locator("#activity-h")).toHaveText("Activity of step wire-passkey-sign-in");
      const rounds = dialog.locator(".activity-round");
      await expect(rounds).toHaveCount(2);
      const [newest, older] = [rounds.nth(0), rounds.nth(1)];
      await expect(newest.locator(".activity-round-title")).toContainText("Attempt 2 · on builder-one");
      await expect(newest).toHaveJSProperty("open", true);
      await expect(newest.locator(".activity-lines").last().locator("li")).toHaveCount(20);
      await expect(newest.locator(".activity-earlier > summary")).toHaveText("Show 3 earlier lines");
      await expect(newest.locator(".activity-earlier")).toHaveJSProperty("open", false);
      await expect(older).toHaveJSProperty("open", false);
      await expect(older.locator(".activity-summary")).toBeVisible();
      await expect(older.locator(".activity-summary")).toHaveText("2 edits, 1 command (1 failed), 1 check (1 failed)");
      await expect(older.locator(".activity-lines")).toBeHidden();
    },
  },
  {
    name: "Tasks: find",
    root: "#tasks-pane",
    open: async (page, { plans }) => {
      // The pane's find bar (#2497): plan:N shows that plan's card alone, each section says how
      // many of its cards match, the query is kept in the address, and a section's link moves
      // the focus to it.
      await openTasks(page, plans);
      await page.locator("#pane-find-input").fill(`plan:${plans.oneRow}`);
      await expect(page.locator(`#plan-${plans.running}`)).toBeHidden();
      await expect(page.locator(`#plan-${plans.oneRow}`)).toBeVisible();
      const tasks = page.locator('#pane-find-sections [data-section="tasks"]');
      await expect(tasks).toHaveText(/^Tasks 1 of \d+$/);
      await expect(page.locator("#pane-find-status")).toHaveText(/^\d+ match(es)? in \d+ sections?$/);
      expect(await page.evaluate(() => location.hash)).toContain(`q=plan%3A${plans.oneRow}`);
      await tasks.getByRole("link").click();
      await expect(page.locator("#tasks-h")).toBeFocused();
    },
  },
  {
    name: "Tasks: find, a wrong value",
    root: "#tasks-pane",
    open: async (page, { plans }) => {
      // A value a qualifier can't read is said under the field, which is marked invalid, and
      // keeps what was typed.
      await openTasks(page, plans);
      const input = page.locator("#pane-find-input");
      await input.fill("peer:review-bot-3 since:later");
      await expect(page.locator("#pane-find-error")).toHaveText(/^since: needs a day/);
      await expect(input).toHaveAttribute("aria-invalid", "true");
      await expect(input).toHaveValue("peer:review-bot-3 since:later");
      await expect(page.locator(`#plan-${plans.oneRow}`)).toBeVisible();
    },
  },
  {
    name: "Tasks: groups",
    root: "#tasks-pane",
    open: async (page, { plans }) => {
      // Tasks by status (#2498): each group a heading whose button collapses it, with its count;
      // collapsing hides its cards and expanding shows them again.
      await openTasks(page, plans);
      const group = page.locator("li.task-group", { has: page.locator(`#plan-${plans.oneRow}`) }).first();
      const toggle = group.locator("[data-group-toggle]").first();
      await expect(toggle).toHaveAttribute("aria-expanded", "true");
      await expect(toggle.locator(".count")).toHaveText(/^\d+$/);
      await toggle.click();
      await expect(toggle).toHaveAttribute("aria-expanded", "false");
      await expect(page.locator(`#plan-${plans.oneRow}`)).toBeHidden();
      await toggle.click();
      await expect(page.locator(`#plan-${plans.oneRow}`)).toBeVisible();
      await expect(toggle).toBeFocused();
    },
  },
  {
    name: "Tasks: filters",
    root: "#tasks-pane",
    open: async (page, { plans }) => {
      // The section's toolbar (#2498): More filters opens the kind, peer, repository, priority
      // and pull request chips; a pressed chip and a sort are kept in the address.
      await openTasks(page, plans);
      await page.locator("#tasks-filter-more-summary").click();
      const plansChip = page.locator('#tasks-filter [data-param="kind"][data-chip="plan"]');
      await plansChip.click();
      await expect(plansChip).toHaveAttribute("aria-pressed", "true");
      await expect(page.locator("#tasks-filter-more-summary")).toHaveText("More filters (1 on)");
      await page.locator("#tasks-filter-sort").selectOption("oldest");
      await expect(page.locator(`#plan-${plans.running}`)).toBeVisible();
      await expect(page.locator("#tasks-filter-count")).toHaveText(/^\d+( of \d+)?$/);
      expect(await page.evaluate(() => location.hash)).toContain("kind=plan");
      expect(await page.evaluate(() => location.hash)).toContain("sort=oldest");
    },
  },
  {
    name: "Tasks: Evidence runs, Show more",
    root: "#tasks-pane",
    open: async (page, { plans }) => {
      // Evidence runs, paged by the server (#2499): the newest 20 of how many, Show more pages
      // back with the focus kept on it, and a chip of its toolbar asks the server again.
      await servePages(page);
      await openTasks(page, plans);
      // The runs are read as their section comes into view (#3182).
      await page.locator("#runs-h").scrollIntoViewIfNeeded();
      const older = page.locator("#runs-older");
      await expect(page.locator("#runs-count")).toHaveText(`20 of ${PAGED.runs}`);
      await older.click();
      await expect(page.locator("#runs-count")).toHaveText(`40 of ${PAGED.runs}`);
      await expect(page.locator("#runs-older-status")).toHaveText(`20 older evidence runs loaded: 40 of ${PAGED.runs} shown.`);
      await expect(older).toBeFocused();
      await expect(older).toHaveText("Show more");
      await page.locator('#runs-filter [data-chip="pass"]').click();
      await expect(page.locator("#runs-count")).toHaveText(String(Math.floor(PAGED.runs / 3)));
      await expect(page.locator("#runs-more")).toBeHidden();
      expect(await page.evaluate(() => location.hash)).toContain("runs-verdict=pass");
    },
  },
  {
    name: "Tasks: Audit log, Load older",
    root: "#tasks-pane",
    open: async (page, { plans }) => {
      // The Audit log, paged by the server (#2499): its newest 50, then the rest, the focus
      // moving to the first entry loaded once nothing older is left.
      await servePages(page);
      await openTasks(page, plans);
      // The log is read as the evidence runs above it come into view (#3182).
      await page.locator("#runs-h").scrollIntoViewIfNeeded();
      await expect(page.locator("#audit-panel")).toBeVisible();
      await expect(page.locator("#audit-count")).toHaveText("50");
      await page.locator("#audit-older").click();
      await expect(page.locator("#audit-count")).toHaveText(String(PAGED.audit));
      await expect(page.locator("#audit-more")).toBeHidden();
      await expect(page.locator("#audit-older-status")).toHaveText(
        `${PAGED.audit - 50} older entries loaded: all ${PAGED.audit} shown, back to the first.`);
      await expect(page.locator("#audit-list > li").nth(50)).toBeFocused();
    },
  },
  {
    name: "Run performance",
    root: "#run-stats-dialog",
    open: async (page, { plans, runs }) => {
      // Performance, under Evidence runs (#2267): each run's time and premium requests, largest
      // first, from its ledger. Plan 612's earlier run was held up three ways, each flag with its
      // evidence and the plan change it suggests; plan 609's tasks reported no premium requests;
      // and a ledger that can't be read is noted, never what it says.
      await openTasks(page, plans);
      await openRunStats(page);
      await expect(page.locator("#run-stats-tab-runs")).toHaveAttribute("aria-selected", "true");
      const run = runCard(page, runs.flagged);
      await expect(run.locator("h3")).toHaveText(`Plan 612 · run ${runs.flagged}`);
      const [time, premium] = [run.locator("table").nth(0), run.locator("table").nth(1)];
      await expect(time.locator("caption")).toHaveText("Time: 5 h 1 min in all, its steps' times added up");
      await expect(time.locator("tbody th")).toHaveText(["Model", "CI", "Slot and hourly-limit waits", "Plan's waits",
        "Check test", "Check lint", "Check build", "Other"]);
      await expect(time.locator("tbody td:last-child")).toHaveText(["55%", "14%", "13%", "9%", "5%", "2%", "2%", "1%"]);
      await expect(premium.locator("caption")).toHaveText("Premium requests: 47 in all");
      await expect(premium.locator("tbody th")).toHaveText(["wire-passkey-sign-in", "write-release-notes", "add-session-store",
        "draft-login-form", "ship-passkey-sign-in"]);
      const flags = run.locator(".run-stats-flag");
      await expect(flags.locator(".badge")).toHaveText(["Model time cap", "Long waits for slots", "Docs on a costly model"]);
      await expect(flags.nth(0)).toContainText("Step wire-passkey-sign-in's model ran into the 1 h cap");
      await expect(flags.nth(0).locator(".run-stats-fix code")).toHaveText("attempts=3");
      await expect(flags.nth(1).locator("dd")).toHaveText(["40 min", "on builder-two (25 min), at the boss (11 min), on builder-one (4 min)",
        "at least 30 min"]);
      await expect(flags.nth(2).locator(".run-stats-fix code")).toHaveText("model=claude-sonnet-5.5");
      const older = runCard(page, runs.older);
      await expect(older).toContainText("Premium requests: none reported.");
      await expect(older).toContainText("No bottleneck flagged.");
      await expect(page.locator("#run-stats-panel-runs .run-stats-skipped li")).toHaveText(
        `Run ${runs.broken}: its ledger isn't valid JSON (line 1, column 3)`);
      // Shown from plan 612's run: the test agent's own runs, newer, come first.
      await run.scrollIntoViewIfNeeded();
    },
  },
  {
    name: "Run performance: per day",
    root: "#run-stats-dialog",
    open: async (page, { plans, runs }) => {
      // Its Per day tab: the tasks the runs placed each day (UTC), newest first, those done and
      // cancelled, their premium requests and their model's and checks' hours. The day of plan
      // 609's run has its two tasks alone: one its timeout cancelled, and no premium requests.
      await openTasks(page, plans);
      await openRunStats(page);
      await page.locator("#run-stats-tab-days").click();
      await expect(page.locator("#run-stats-panel-days")).toBeVisible();
      await expect(page.locator("#run-stats-panel-runs")).toBeHidden();
      const day = page.locator("#run-stats-panel-days tbody tr")
        .filter({ has: page.locator(`time[datetime="${runDay(runs.older)}"]`) });
      await expect(day.locator("td")).toHaveText(["2", "1", "1", "not reported", "0.70", "0.05"]);
    },
  },
  {
    name: "Run performance: per member, by keyboard",
    root: "#run-stats-dialog",
    open: async (page, { plans, runs }) => {
      // With the keyboard: Enter on Performance opens it, focus in Since, and Escape closes it,
      // focus back on Performance. Tab goes from Since through Plan and Show runs to the open
      // tab; the arrow keys and End move along the tabs, each opening its panel, and Tab goes on
      // into it: Per member, each member's tasks for these runs.
      await openTasks(page, plans);
      const opener = page.locator("#runs-stats-btn");
      await opener.focus();
      await page.keyboard.press("Enter");
      await expect(page.locator("#run-stats-since")).toBeFocused();
      await expect(runCard(page, runs.flagged)).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(page.locator("#run-stats-dialog")).toBeHidden();
      await expect(opener).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(page.locator("#run-stats-since")).toBeFocused();
      await expect(page.locator("#run-stats-submit")).toBeEnabled();
      for (const next of ["#run-stats-plan", "#run-stats-submit", "#run-stats-tab-runs"]) {
        await page.keyboard.press("Tab");
        await expect(page.locator(next)).toBeFocused();
      }
      await page.keyboard.press("ArrowRight");
      await expect(page.locator("#run-stats-tab-days")).toBeFocused();
      await expect(page.locator("#run-stats-panel-days")).toBeVisible();
      await page.keyboard.press("End");
      const tab = page.locator("#run-stats-tab-members");
      await expect(tab).toBeFocused();
      await expect(tab).toHaveAttribute("aria-selected", "true");
      const panel = page.locator("#run-stats-panel-members");
      await expect(panel).toBeVisible();
      await expect(page.locator("#run-stats-panel-days")).toBeHidden();
      for (const name of ["builder-one", "builder-two", "review-bot-3"]) {
        await expect(panel.locator("tbody th").filter({ hasText: name })).toHaveCount(1);
      }
      await page.keyboard.press("Tab");
      await expect(panel).toBeFocused();
    },
  },
  {
    name: "Run performance: filters",
    root: "#run-stats-dialog",
    open: async (page, { plans, runs }) => {
      // The command's --since and --plan, typed and sent with Enter. A duration without its unit
      // is refused in the agent's words, under the form, Since marked and focused, what was typed
      // kept; then the last day of plan 612 keeps its run alone, the request saying both.
      await openTasks(page, plans);
      await openRunStats(page);
      const since = page.locator("#run-stats-since");
      const plan = page.locator("#run-stats-plan");
      await since.fill("7");
      await since.press("Enter");
      await expect(page.locator("#run-stats-error")).toHaveText('a duration is a number and a unit (m, h or d), like 7d, not "7"');
      await expect(since).toHaveAttribute("aria-invalid", "true");
      await expect(since).toBeFocused();
      await expect(since).toHaveValue("7");
      await since.fill("1d");
      await plan.fill("612");
      const asked = page.waitForRequest((request) => new URL(request.url()).pathname === "/api/runs/stats");
      await plan.press("Enter");
      const query = new URL((await asked).url()).searchParams;
      expect([query.get("since"), query.get("plan")]).toEqual(["1d", "612"]);
      await expect(page.locator("#run-stats-said")).toContainText("Plan 612's runs in the last 1d");
      await expect(page.locator("#run-stats-panel-runs .run-stats-run")).toHaveCount(1);
      await expect(runCard(page, runs.flagged)).toBeVisible();
      await expect(page.locator("#run-stats-error")).toBeHidden();
      await expect(since).not.toHaveAttribute("aria-invalid", "true");
    },
  },
  {
    name: "Run performance: no ledgers",
    root: "#run-stats-dialog",
    open: async (page, { plans }) => {
      // While no run has a ledger, what fills the view takes its tabs' place, and the runs left
      // out are counted. The test agent's runs have ledgers: a route of the check's own answers
      // as an agent whose two runs are from before ledgers were kept.
      await page.route((url) => url.pathname === "/api/runs/stats", (route) => route.fulfill({ json: NO_LEDGERS }));
      await openTasks(page, plans);
      await openRunStats(page);
      await expect(page.locator("#run-stats-tabs")).toBeHidden();
      await expect(page.locator("#run-stats-panel-runs")).toBeHidden();
      await expect(page.locator("#run-stats-empty")).toHaveText(/^No run has a ledger yet\. Run a Plan: the boss keeps a ledger/);
      await expect(page.locator("#run-stats-said")).toHaveText(
        "Plan runs, from their ledgers: 0 runs. Left out: 2 runs without a ledger, from before ledgers were kept or not plan runs.");
    },
  },
  {
    name: "Inbox",
    root: "#inbox-page",
    open: async (page) => {
      // The Inbox's page (#3523) and its requests (start.mjs writes them, seed.mjs's inboxFiles):
      // two waiting, one asked in two places, one graded, the one from outside, and the ignored
      // one, unfolded; the first one selected, its reading pane showing with its grade form open.
      // The two mails for your information fold into one group, open as it holds two (#2893).
      await openInbox(page);
      const panel = page.locator("#inbox-panel");
      await expect(panel).toBeVisible();
      await expect(page.locator("#inbox-list li.inbox-request")).toHaveCount(4);
      await expect(page.locator("#inbox-list > li.inbox-group")).toHaveCount(1);
      await expect(page.locator("#inbox-list > li.inbox-group .inbox-group-toggle")).toHaveAttribute("aria-expanded", "true");
      await page.locator("#inbox-ignored-summary").click();
      await expect(page.locator("#inbox-ignored-list > li.inbox-request")).toHaveCount(1);
      await page.locator('#inbox-list [data-request="1a2b3c4d"] .inbox-row-open').click();
      await expect(page.locator("#inbox-1a2b3c4d-reading")).toBeVisible();
      await page.locator('#inbox-list [data-request="1a2b3c4d"] [data-inbox-focus="grade"]').click();
      await expect(page.locator("#inbox-1a2b3c4d-grade")).toBeVisible();
      await expect(page.locator("#inbox-tallies > li")).toHaveCount(1);
      await panel.scrollIntoViewIfNeeded();
    },
  },
  {
    name: "Inbox: a long queue",
    root: "#inbox-page",
    open: async (page) => {
      // #2893: 110 requests (ux/inbox-long.mjs), as the agent would list them after a busy week:
      // 40 review requests in widgets folded into one group, two small groups open, then the
      // others alone, the first 50 rows or groups with Show more; the newest selected, its
      // reading pane beside the list at 1024 px and under its row elsewhere, and the one under
      // it checked, with the bulk bar.
      await openLongInbox(page, () => openInbox(page));
    },
  },
  {
    name: "Inbox: a request from outside",
    root: "#inbox-page",
    // Rule 12 (ux/untrusted.mjs): watches what the page sends to other hosts from its load on.
    watch: watchUntrusted,
    open: async (page) => {
      // The request whose text is hostile (seed.mjs, UNTRUSTED), its row in view as the Inbox
      // lists it, not selected: its count of hidden characters shows on the row itself.
      await openInbox(page);
      const row = page.locator(`#inbox-list [data-request="${UNTRUSTED.id}"]`);
      await expect(row).toBeVisible();
      await row.scrollIntoViewIfNeeded();
    },
  },
  {
    name: "Inbox from its address",
    root: "#inbox-page",
    sizes: [{ width: 390, height: 844 }, { width: 1024, height: 768 }],
    open: async (page) => {
      // #2564, #3523: the address #inbox opens the Inbox's page in place of the panes at any
      // width, its heading focused; How the Inbox works stays folded, and a Teams chat shows by
      // its name or kind, never its id.
      await goTo(page, "#inbox");
      const panel = page.locator("#inbox-panel");
      await expect(panel).toBeVisible();
      await expect(page.locator("#inbox-h")).toBeFocused();
      await expect(page.locator(".layout")).toBeHidden();
      await expect(page.locator("#inbox-how")).not.toHaveAttribute("open", /.*/);
      await expect(panel).not.toContainText("19:");
    },
  },
  {
    name: "Inbox: a request from its address",
    root: "#inbox-page",
    sizes: [{ width: 390, height: 844 }, { width: 1280, height: 800 }],
    open: async (page) => {
      // #3523: #inbox/<request> selects it: on a wide screen its reading pane shows beside the
      // list, its row focused; on a phone in place of the list, with Back to it, focused.
      await openInbox(page, "#inbox/1a2b3c4d");
      const reading = page.locator("#inbox-1a2b3c4d-reading");
      await expect(reading).toBeVisible();
      const phone = (page.viewportSize()?.width ?? 1280) <= 760;
      await expect(phone ? reading : page.locator('#inbox-list [data-request="1a2b3c4d"] .inbox-row-open')).toBeFocused();
      if (phone) await expect(reading.locator(".inbox-reading-back")).toBeVisible();
    },
  },
  {
    name: "Inbox settings",
    root: "#inbox-repo-dialog",
    open: async (page) => {
      // acme/app's row in GitHub and the tracker shows its Inbox settings, which open from it.
      await openSettings(page, "github");
      const open = page.locator('#github [data-inbox-settings="github.com/acme/app"]');
      await expect(open).toBeVisible();
      await open.click();
      await expect(page.locator("#inbox-repo-dialog")).toBeVisible();
      await expect(page.locator("#inbox-repo-channels .inbox-channel")).toHaveCount(1);
    },
  },
  {
    name: "Inbox: what the handlers did",
    root: "#inbox-page",
    open: async (page) => {
      // Under the first request, selected, its handler's follow and run in its reading pane
      // (start.mjs writes them, seed.mjs's inboxFiles): the practice draft's grade form open on
      // small edits, its text to edit, and the approval that waits for the sign-off, its edit
      // form open.
      await openInbox(page);
      const row = page.locator('#inbox-list [data-request="1a2b3c4d"]');
      await row.locator(".inbox-row-open").click();
      await expect(row.locator(".inbox-follow")).toHaveCount(1);
      await expect(row.locator(".inbox-proposal")).toHaveCount(3);
      await row.locator('[data-inbox-focus="7b8c9d0e-1-grade"]').click();
      await row.locator("#inbox-p-7b8c9d0e-1-grade-small-edits").check();
      await expect(row.locator("#inbox-p-7b8c9d0e-1-grade-text")).toBeVisible();
      await row.locator('[data-inbox-focus="7b8c9d0e-2-edit"]').click();
      await expect(row.locator("#inbox-p-7b8c9d0e-2-edit-text")).toBeVisible();
      await row.locator(".inbox-handled").scrollIntoViewIfNeeded();
    },
  },
  {
    name: "Inbox: a sign-off refused as changed",
    root: "#inbox-page",
    // Rule 14: the agent refuses the sign-off as changed since its card showed it.
    stale: true,
    open: async (page) => {
      // The first request's run, its sign-off offering "Approve and always allow …" (#2623,
      // e2e/ux/inbox-standing.mjs), ticked and signed off: refused, its card shows the change as
      // it is now, unticked, and says "Changed since you looked — review again".
      await openStaleSignOff(page, () => openInbox(page));
    },
  },
  {
    name: "Settings: Inbox, standing approvals",
    root: "#settings",
    open: async (page) => {
      // Settings › Inbox › Standing approvals (#2623): two, each with its action, repository,
      // end and Revoke.
      await openStandingList(page, () => openSettings(page, "inbox"));
    },
  },
  {
    name: "Inbox handler",
    root: "#inbox-handler-dialog",
    measure: handlerLayout,
    open: async (page) => {
      // Settings › Inbox › Inbox actions: review's Change… opens its dialog, its pickers filled;
      // approving gets acme/app's own policy, auto, which says an organization may require a
      // human reviewer.
      await openSettings(page, "inbox");
      await expect(page.locator("#inbox-handlers .inbox-handler")).toHaveCount(2);
      // Add a handler…, clicked as a person does, opens the dialog for a new handler, and its
      // Cancel closes it having sent nothing (#2563).
      const dialog = page.locator("#inbox-handler-dialog");
      const changes = [];
      // The legs of its Rule of Two (#2668), which it asks for as it opens, change nothing.
      const watch = (request) => {
        const where = new URL(request.url()).pathname;
        if (request.method() !== "GET" && where.startsWith("/api/inbox/actions") && where !== "/api/inbox/actions/rule-of-two") changes.push(request.url());
      };
      page.on("request", watch);
      await page.locator("#settings-inbox").getByRole("button", { name: "Add a handler…", exact: true }).click();
      await expect(dialog).toBeVisible();
      await expect(page.locator("#inbox-handler-h")).toHaveText("Add a handler");
      await expect(page.locator("#inbox-handler-kind")).toHaveValue("");
      await expect(page.locator("#inbox-handler-kind")).toBeFocused();
      await expect(page.locator("#inbox-handler-save")).toBeEnabled();
      await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
      await expect(dialog).toBeHidden();
      page.off("request", watch);
      expect(changes).toEqual([]);
      await page.locator('#inbox-handlers [data-handler="review"] [data-handler-change]').click();
      await expect(page.locator("#inbox-handler-dialog")).toBeVisible();
      await page.locator("#inbox-handler-action-approve-add").click();
      const repo = page.locator("#inbox-handler-action-approve-repos .inbox-handler-repo").first();
      await repo.locator("select").first().selectOption("github.com/acme/app");
      await repo.locator("select").nth(1).selectOption("auto");
      await expect(repo.locator(".inbox-handler-warn")).toBeVisible();
    },
  },
  {
    // A built-in picked fills What it covers; a number it checks says what is wrong under its own
    // input (e2e/ux/inbox-handler.mjs, #2564), the title and buttons in view.
    name: "Inbox handler: a field it checks",
    root: "#inbox-handler-dialog",
    measure: handlerLayout,
    open: openHandlerChecked,
  },
  {
    name: "Inbox handler: the agent's refusal under its field",
    root: "#inbox-handler-dialog",
    measure: handlerLayout,
    open: openHandlerRefused,
  },
  {
    name: "Plan graph",
    root: "#graph-dialog",
    measure: graphFit,
    open: async (page, { plans }) => {
      await openTasks(page, plans);
      await openGraph(page, plans.running);
    },
  },
  {
    name: "Plan table",
    root: "#graph-dialog",
    // Its hyphenated step names whole on one line, and its Links column inside its rows.
    measure: tableFit,
    open: async (page, { plans }) => {
      await openTasks(page, plans);
      await openGraph(page, plans.running);
      await page.locator('#graph-dialog [data-pg-view="table"]').click();
      await expect(page.locator("#graph-dialog table.pg-table")).toBeVisible();
      // A row's links, which its Links check measures: a step's issue comes from the board as
      // the plan runs (seed.mjs), and its row shows it, beside the step's button, once the page
      // has it.
      const link = page.locator("#graph-dialog table.pg-table tbody .pg-links a").first();
      await expect(link).toBeVisible({ timeout: 30000 });
    },
  },
  {
    name: "One-row plan graph",
    root: "#graph-dialog",
    // Its drawing no taller than its row, and its canvas no taller than the drawing.
    measure: graphFit,
    open: async (page, { plans }) => {
      await openTasks(page, plans);
      await expect(page.locator(`#plan-graph-btn-${plans.oneRow}`)).toBeVisible();
      await openGraph(page, plans.oneRow);
    },
  },
  {
    // The plan editor, a page of its own (#2671, e2e/ux/plan-editor.mjs), opened by its address
    // at a laptop's window and a phone's: its heading focused on arrival, and Run plan in its
    // sticky footer, in view.
    name: "Plan editor",
    root: "#plan-editor-page",
    sizes: PLAN_EDITOR_SIZES,
    measure: planEditorFooter,
    open: (page) => openPlanEditor(page),
  },
  // Each view by its own address, with a long plan: Run plan stays in view wherever the page
  // scrolls.
  ...PLAN_EDITOR_VIEWS.map(({ view, name }) => ({
    name: `Plan editor: ${name}`,
    root: "#plan-editor-page",
    sizes: PLAN_EDITOR_SIZES,
    measure: planEditorFooter,
    open: (page) => openPlanEditor(page, { view, plan: LONG_PLAN }),
  })),
  {
    name: "Board items",
    root: "#tracker-items-dialog",
    // Its text flow (#2022): each item once, the run's progress saying what it counts, nothing
    // cut, facts and notes where a title starts, and the run's sub-issues in order.
    measure: boardItemsFlow,
    open: async (page) => {
      await openSettings(page, "github");
      await page.locator("#settings-github").getByRole("button", { name: "Board items" }).click();
      await expect(page.locator("#tracker-items-dialog")).toBeVisible();
      await expect(page.locator("#tracker-items > li").first()).toBeVisible();
      // The running plan's run works on #101 (seed.mjs): its card says how far the run is, and
      // its tree, opened, shows #102, #103 and the run's steps' sub-issues (a closed one hides),
      // which come from the board as the run makes them.
      const run = page.locator("#tracker-items li.tracker-item").filter({ has: page.locator(".tracker-item-title", { hasText: /^#101 / }) });
      await expect(run.locator(".tracker-item-facts")).toContainText(/steps? done/, { timeout: 30000 });
      const toggle = run.locator('button.tracker-toggle[aria-label="Sub-issues of #101"]');
      if ((await toggle.getAttribute("aria-expanded")) === "false") await toggle.click();
      const tree = run.locator('ul.tracker-tree[aria-label="Sub-issues of #101"]');
      await expect(tree).toBeVisible();
      await expect.poll(() => tree.locator(".tracker-node-line > a").count(), { timeout: 30000 }).toBeGreaterThanOrEqual(3);
    },
  },
  ...SETTINGS.map(([id, title]) => ({
    name: `Settings: ${title}`,
    root: "#settings",
    open: (page) => openSettings(page, id),
  })),
  {
    name: "Stand-in dialog",
    root: "#standin-dialog",
    measure: standinLayout,
    open: (page) => openStandin(page),
  },
  {
    name: "Stand-in dialog: Topics",
    root: "#standin-dialog",
    measure: standinLayout,
    open: async (page) => {
      // The stand-in's topic as a card, then the form that adds one, in its sections.
      await openStandin(page, "topics");
      await expect(page.locator("#standin-topic-list li.standin-topic")).toHaveCount(1);
      await expect(page.locator("#standin-topic-skills-list label.check").first()).toBeVisible();
    },
  },
  {
    name: "Stand-in dialog: Where it listens",
    root: "#standin-dialog",
    measure: standinLayout,
    open: async (page) => {
      // Its mention names as chips and its places, each a compact row; adding a place, folded
      // while places are listed, opened.
      await openStandin(page, "listening");
      await expect(page.locator("#standin-mention-list li.form-chip")).toHaveCount(2);
      await expect(page.locator("#standin-listened-list li.standin-entry")).toHaveCount(3);
      const adding = page.locator("#standin-find-section");
      await expect(adding).not.toHaveAttribute("open");
      await adding.locator("summary").click();
      await expect(page.locator("#standin-find-form")).toBeVisible();
      // Measured whole, and shown from its top: the click scrolled the tab down to the section.
      await page.locator("#standin-panel-listening").evaluate((panel) => { panel.scrollTop = 0; });
    },
  },
  {
    name: "Stand-in dialog: Where it listens, a long poll history",
    root: "#standin-dialog",
    measure: standinLayout,
    sizes: [{ width: 390, height: 844 }, { width: 1440, height: 900 }],
    open: async (page) => {
      // Polls with 28 unnamed chats and a listed one (#2784; e2e/ux/standin.mjs): a summary and
      // four lines, the reads folded until Show reads… is pressed from the keyboard, then their
      // table, a row per place, measured open.
      await page.route((url) => url.pathname === "/api/standin", async (route) => {
        if (route.request().method() !== "GET") return route.fallback();
        const response = await route.fetch();
        const info = await response.json();
        await route.fulfill({ response, json: { ...info, polls: longPollHistory(info.polls) } });
      });
      await openStandin(page, "listening");
      await expect(page.locator("#standin-read-h")).toHaveText("Polls");
      await expect(page.locator("#standin-read-summary")).toContainText("Last 24 h: 29 chats (18 group, 8 meeting, 3 1:1) read");
      await expect(page.locator("#standin-read-list > li")).toHaveText([
        /^Design review/, /^17 group chats/, /^8 meeting chats/, /^3 1:1 chats/,
      ]);
      const toggle = page.getByRole("button", { name: "Show reads…", exact: true });
      await expect(toggle).toHaveAttribute("aria-expanded", "false");
      await toggle.scrollIntoViewIfNeeded();
      expect(await page.evaluate(pollsFolded)).toBeNull();
      await toggle.focus();
      await page.keyboard.press("Enter");
      const hide = page.getByRole("button", { name: "Hide reads", exact: true });
      await expect(hide).toBeFocused();
      await expect(hide).toHaveAttribute("aria-expanded", "true");
      const table = page.getByRole("region", { name: "Chats and channels read in the last 24 h", exact: true });
      await expect(table.locator("tbody tr")).toHaveCount(29);
      // Measured whole, and shown from its top: Polls, below the form, scrolled its footer away.
      await page.locator("#standin-panel-listening").evaluate((panel) => { panel.scrollTop = 0; });
    },
  },
  {
    name: "Stand-in dialog: Who and limits",
    root: "#standin-dialog",
    measure: standinLayout,
    open: async (page) => {
      // The subjects it never answers, as chips, then who it answers, what it may share,
      // urgent issues and its limits.
      await openStandin(page, "rules");
      await expect(page.locator("#standin-never-list li.form-chip").first()).toBeVisible();
    },
  },
  {
    name: "Stand-in dialog: Drafts",
    root: "#standin-dialog",
    measure: standinLayout,
    open: async (page) => {
      // What drafts may use (#3799): memory and the knowledge base, the MCP tools by server and
      // the skills, each with its switch.
      await openStandin(page, "drafts");
      await expect(page.locator("#standin-drafts-memory")).toBeVisible();
    },
  },
  {
    name: "Stand-in dialog: Try it",
    root: "#standin-dialog",
    measure: standinLayout,
    open: async (page) => {
      // A question tried, its result beside it (e2e/ux/standin.mjs): a message taken, with what
      // is missing for an answer and the buttons to add it.
      const { name, email } = STANDIN_TRIAL.asker;
      await page.route((url) => url.pathname === "/api/standin", async (route) => {
        const response = await route.fetch();
        const info = await response.json();
        info.audience = {
          everyone: false, allow: [email], deny: [], shown: `only ${email}`,
          allow_people: [{ id: email, name, email }], allow_count: 1,
        };
        await route.fulfill({ response, json: info });
      });
      await page.route((url) => url.pathname === "/api/standin/try", (route) => route.fulfill({ json: STANDIN_TRIAL }));
      await openStandin(page, "try");
      const asker = page.locator("#standin-try-asker");
      await asker.press("Tab");
      await expect(page.getByLabel("Pick from your allow list")).toBeFocused();
      await page.keyboard.press("ArrowDown");
      await expect(asker).toHaveValue(`${name} <${email}>`);
      await page.locator("#standin-try-question").fill(STANDIN_TRIAL.question);
      await page.locator("#standin-try-submit").click();
      await expect(page.locator("#standin-try-result .standin-missing button")).toHaveCount(3);
    },
  },
  {
    name: "Documents",
    root: "#docs-dialog",
    measure: branchRow,
    open: async (page) => {
      // The linked repository, whose row the Branch or pull request field shares: the form
      // lists the repositories the page knows when it opens.
      await page.waitForFunction(() => typeof github !== "undefined" && (github?.repos?.length ?? 0) > 0);
      await page.locator("#docs-open").click();
      await expect(page.locator("#docs-dialog")).toBeVisible();
      await page.locator("#docs-source").selectOption("repo");
      await expect(page.locator("#docs-at")).toBeVisible();
      await expect(page.locator("#docs-repo")).toHaveValue("app");
    },
  },
  {
    name: "Documents: a README with a table",
    root: "#docs-dialog",
    frame: "#docs-frame",
    frameMeasure: tableHeaders,
    open: async (page) => {
      // The linked repository's README, at its branch, as the fake GitHub has it: the test agent
      // has no providers, so it serves no folder and Documents offers no shared folder.
      await page.waitForFunction(() => typeof github !== "undefined" && (github?.repos?.length ?? 0) > 0);
      await page.locator("#docs-open").click();
      await expect(page.locator("#docs-dialog")).toBeVisible();
      await page.locator("#docs-source").selectOption("repo");
      await expect(page.locator("#docs-repo")).toHaveValue("app");
      await page.locator("#docs-submit").click();
      await expect(page.locator("#docs-frame")).toBeVisible();
      await expect(page.frameLocator("#docs-frame").getByRole("columnheader", { name: "Provider" })).toBeVisible();
    },
  },
  {
    name: "New topic",
    root: "#kb-new-dialog",
    open: async (page, { plans }) => {
      await openTasks(page, plans);
      await page.locator("#kb-new-btn").click();
      await expect(page.locator("#kb-new-dialog")).toBeVisible();
    },
  },
  {
    name: "Edit topic",
    root: "#kb-edit-dialog",
    open: async (page, { plans }) => {
      await openTasks(page, plans);
      // The topics are read with Health, as its section above them comes into view (#3182).
      await page.locator("#health-h").scrollIntoViewIfNeeded();
      await page.locator('#kb-list [data-topic="onboarding"] .run-open').click();
      await page.locator("#run-edit-topic").click();
      await expect(page.locator("#kb-edit-dialog")).toBeVisible();
    },
  },
  {
    name: "From an idea",
    root: "#idea-new-dialog",
    open: async (page, { plans }) => {
      await openTasks(page, plans);
      await page.locator("#idea-new-btn").click();
      await expect(page.locator("#idea-new-dialog")).toBeVisible();
    },
  },
  {
    // Filled with long text, Reviewers and checks open, at a laptop's window and a phone's
    // (e2e/ux/idea.mjs), on the agent with the long squad: its title and actions stay in view as
    // its body scrolls, nothing runs sideways, and axe finds nothing at all.
    name: "New from an idea: the idea, filled",
    root: "#idea-new-dialog",
    sizes: IDEA_SIZES,
    agent: "squads",
    axe: "all",
    measure: ideaLayout,
    open: (page, { plans }) => openIdeaFilled(page, { openTasks: (p) => openTasks(p, plans) }),
  },
  {
    name: "New from an idea: the preview",
    root: "#idea-new-dialog",
    sizes: IDEA_SIZES,
    agent: "squads",
    axe: "all",
    measure: ideaLayout,
    open: (page, { plans }) => openIdeaFilled(page, { openTasks: (p) => openTasks(p, plans), preview: true }),
  },
  {
    name: "Get started",
    root: "#start",
    open: async (page) => {
      await goTo(page, "#start");
      await expect(page.locator("#start")).toBeVisible();
      await expect(page.locator("#start-steps > li").nth(3)).toBeVisible();
      // Step 3 counts the checks on the workers' folders (this agent's app has none of its own):
      // ticked, it names them and never says "no checks yet".
      const repository = page.locator('#start-steps > li[aria-labelledby="start-repository-h"]');
      await expect(repository).toHaveAttribute("data-done", "true");
      const checked = repository.locator(".start-status");
      for (const place of ["builder-one (test, lint, e2e)", "builder-two (test, lint)", "review-bot-3 (test)"]) {
        await expect(checked).toContainText(place);
      }
      await expect(checked).not.toContainText("no checks yet");
      // Step 4 lists the connected coding peers as workers, the offline one apart, and no
      // Microsoft 365 digital worker.
      const machines = page.locator('#start-steps > li[aria-labelledby="start-machines-h"]');
      await expect(machines).toHaveAttribute("data-done", "true");
      const workers = page.locator("#start-workers");
      for (const name of ["builder-one", "builder-two", "review-bot-3"]) await expect(workers).toContainText(name);
      await expect(workers).not.toContainText("old-laptop");
      await expect(page.locator("#start-offline")).toContainText("old-laptop");
      await expect(machines).not.toContainText("m365-");
    },
  },
  {
    name: "Get started: Set up more",
    root: "#start",
    open: async (page) => {
      await openSetUpMore(page);
      await page.locator("#start-more-h").scrollIntoViewIfNeeded();
      for (const cap of SET_UP_MORE) {
        const item = page.locator(`#start-more > li[aria-labelledby="start-more-${cap.id}-h"]`);
        await expect(item.locator("h3")).toHaveText(cap.name);
        await expect(page.locator(`#start-more-${cap.id}-status`)).toHaveText(/^(Set up|Not set up): ./);
        await expect(page.locator(`#start-more-${cap.id}-open`)).toHaveText(/^(Set up|Change)$/);
      }
      // What the test agent has: no Work IQ sign-in, no schedule, no approving offer, and no
      // folder it serves (it has no providers), so Plan conventions, which reads the linked
      // folders Settings › Shared folders lists, finds none, though acme/app is linked.
      await expect(page.locator("#start-more-workiq-status")).toHaveText(/^Not set up: /);
      await expect(page.locator("#start-more-schedules-status")).toHaveText("Not set up: None yet");
      await expect(page.locator("#start-more-approvals-status")).toHaveText(/^Not set up: /);
      await expect(page.locator("#start-more-conventions-status")).toHaveText("Not set up: No linked repository");
      await expect(page.locator("#start-more-conventions-needs")).toHaveText("Needs: a linked repository and .proofkin/plan-conventions.md in it");
      await expect(page.locator("#start-more-summary")).toHaveText(/^\d of 8 set up\.$/);
    },
  },
  ...SET_UP_MORE.map((cap) => ({
    name: `Set up more: ${cap.name}`,
    root: "#setup-guide",
    open: (page) => openGuide(page, cap),
  })),
];
