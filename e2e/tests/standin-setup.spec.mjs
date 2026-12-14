// The UX check of Set up answering here (#1847, ui/standin-setup.js), the guided flow that sets
// up answering in a chat, team or channel: walked with the keyboard alone on the test agent, from
// Add in Where it listens to the flow's end, and left at a step and reopened from the place's row,
// at 1024, 1440 and 1920 px wide, in the light and dark themes (the standin-setup projects). Each
// step is held to the UX check's measurements and to axe, as screens.spec.mjs holds a screen, and
// its screenshot is kept. Its projects run on agents of their own: the places and topics these
// tests add would change what the screens' tests count. What would reach Microsoft 365 or a model
// comes from routes of the check's own (e2e/ux/standin-setup.mjs).
import { test, expect } from "../ux/fixtures.mjs";
import { describeFailures } from "../ux/run.mjs";
import { standinLayout } from "../ux/standin.mjs";
import {
  ASKER, QUESTIONS, SETUP, SOURCE_FILE, SUBJECT, addPlace, expectStep, holdToTheCheck, placeFor,
  routeTheFlow, savedPlace, setUpHere, tabTo,
} from "../ux/standin-setup.mjs";

/** The window sizes: each width with a usual height for it. */
const SIZES = [
  { width: 1024, height: 768 },
  { width: 1440, height: 900 },
  { width: 1920, height: 1080 },
];

/** Runs `walk` with a list for what the UX check finds on the way, then fails on what fails: the
 * list goes to the report as screens.spec.mjs's does, with the known and report-only findings
 * (rules.mjs), also when the walk stops early. */
async function heldToTheCheck(testInfo, walk) {
  const found = [];
  let walked = false;
  try {
    await walk(found);
    walked = true;
  } finally {
    if (walked || found.length) {
      await testInfo.attach("ux-failures", { body: JSON.stringify(found, null, 2), contentType: "application/json" });
      await testInfo.attach("ux-known", { body: JSON.stringify(found.known ?? [], null, 2), contentType: "application/json" });
      await testInfo.attach("ux-reported", { body: JSON.stringify(found.reported ?? [], null, 2), contentType: "application/json" });
    }
  }
  expect([...found], `${found.length} UX failure(s)\n${describeFailures(found)}`).toEqual([]);
}

test.describe("Set up answering here", () => {
  for (const size of SIZES) {
    test.describe(`${size.width} px`, () => {
      test.use({ viewport: size });

      test("is walked with the keyboard alone from Add to its end, each step passing the UX check", async ({ signedIn: page, agent }, testInfo) => {
        test.setTimeout(300000);
        const place = placeFor(testInfo, "Release", size.width);
        await routeTheFlow(page, place);
        await heldToTheCheck(testInfo, async (found) => {
          const check = (screen) => holdToTheCheck(page, testInfo, found, `Set up answering: ${screen}`);
          const dialog = page.locator(SETUP);
          const announce = page.locator("#standin-setup-announce");
          const submit = page.locator("#standin-setup-submit");
          await addPlace(page, place);
          await setUpHere(page, place);

          // Subject: the suggested subject, then a save with no topic named, refused next to the
          // new topic's name, which takes the focus.
          await expectStep(page, 1, "Subject");
          await expect(page.locator("#standin-setup-suggestion")).toHaveText(SUBJECT);
          await expect(announce).toHaveText(`Suggested subject: ${SUBJECT}.`);
          await check("Subject");
          await tabTo(page, submit);
          await expect(submit).toHaveText("Save and continue");
          await page.keyboard.press("Enter");
          const topicName = page.getByRole("textbox", { name: "Name of the new topic", exact: true });
          await expect(topicName).toBeFocused();
          await expect(topicName).toHaveAttribute("aria-invalid", "true");
          await expect(page.locator("#standin-setup-topic-name-error")).toContainText("name a new one and say what it covers");
          await check("Subject, refused");
          await page.keyboard.type(place.topic);
          await page.keyboard.press("Tab");
          await expect(page.getByRole("textbox", { name: "What it covers", exact: true })).toBeFocused();
          await page.keyboard.type("Release dates and what each release ships");
          await tabTo(page, page.getByRole("button", { name: "Use in the brief", exact: true }), { back: true });
          await page.keyboard.press("Enter");
          const brief = page.getByRole("textbox", { name: "Brief", exact: true });
          await expect(brief).toBeFocused();
          await expect(brief).toHaveValue(SUBJECT);
          await page.keyboard.press("Control+End");
          await page.keyboard.type(". Release managers ask here.");
          await tabTo(page, submit);
          await page.keyboard.press("Enter");

          // Sources: a file chosen and added, the step staying for another, then saved.
          await expectStep(page, 2, "Sources");
          await expect(announce).toHaveText("Subject saved. Step 2 of 6: Sources.");
          const topicNow = page.locator("#standin-setup-topic-now");
          await expect(topicNow).toContainText(`The topic ${place.topic}: no knowledge, no sources.`);
          await tabTo(page, page.getByRole("button", { name: "Choose a file…", exact: true }));
          const chooser = page.waitForEvent("filechooser");
          await page.keyboard.press("Enter");
          await (await chooser).setFiles(SOURCE_FILE);
          await expect(page.locator("#standin-setup-file-name")).toHaveText(`${SOURCE_FILE.name} chosen.`);
          await tabTo(page, page.getByRole("button", { name: "Add source", exact: true }));
          await page.keyboard.press("Enter");
          await expect(announce).toContainText(`added to ${place.topic}.`);
          await expect(topicNow).toContainText("1 source.");
          await check("Sources");
          await tabTo(page, submit);
          await page.keyboard.press("Enter");

          // Skills and read-only tools: what the agent suggests for the subject, then Skip.
          await expectStep(page, 3, "Skills and read-only tools");
          await expect(page.locator("#standin-setup-suggested")).not.toContainText("Finding the skills");
          await check("Skills and read-only tools");
          await tabTo(page, page.getByRole("button", { name: "Skip this step", exact: true }));
          await page.keyboard.press("Enter");

          // Rules: the topic's expert typed, then saved.
          await expectStep(page, 4, "Rules");
          await expect(announce).toHaveText("Skills and read-only tools skipped. Step 4 of 6: Rules.");
          await tabTo(page, page.getByRole("textbox", { name: `Who knows ${place.topic} (optional)`, exact: true }));
          await page.keyboard.type("Megan Bowen");
          await check("Rules");
          await tabTo(page, submit);
          await page.keyboard.press("Enter");

          // Try it: the suggested questions, tried as one asker, and how each went; Continue goes on.
          await expectStep(page, 5, "Try it");
          await expect(announce).toHaveText(`${QUESTIONS.length} questions suggested to try.`);
          await expect(page.getByRole("textbox", { name: "Question 1", exact: true })).toHaveValue(QUESTIONS[0]);
          await tabTo(page, page.getByRole("textbox", { name: "Who asks", exact: true }));
          await page.keyboard.type(ASKER);
          await tabTo(page, submit);
          await expect(submit).toHaveText("Try questions");
          await page.keyboard.press("Enter");
          await expect(page.getByRole("heading", { name: "How each question went", exact: true })).toBeVisible();
          await expect(page.locator("#standin-setup-tried li")).toHaveCount(QUESTIONS.length);
          await expect(announce).toHaveText(`Tried ${QUESTIONS.length} questions: Answers: 1; Takes a message: ${QUESTIONS.length - 1}. Continue goes on.`);
          await expect(submit).toHaveText("Continue");
          await check("Try it, tried");
          await tabTo(page, submit);
          await page.keyboard.press("Enter");

          // Practice, then go live: it practices there, saved; the flow is then done.
          await expectStep(page, 6, "Practice, then go live");
          await expect(page.getByRole("radio", { name: /^Practice:/ })).toBeChecked();
          await check("Practice, then go live");
          await tabTo(page, submit);
          await expect(submit).toHaveText("Save and finish");
          await page.keyboard.press("Enter");
          const heading = page.locator("#standin-setup-step-h");
          await expect(heading).toHaveText("All steps done");
          await expect(heading).toBeFocused();
          await expect(announce).toHaveText(`Practice, then go live saved. Set-up finished in ${place.shown}.`);
          await expect(page.getByRole("button", { name: "Skip this step", exact: true })).toBeHidden();
          await check("finished");
          await tabTo(page, submit);
          await expect(submit).toHaveText("Done");
          await page.keyboard.press("Enter");

          // Closed, it gives the focus back to the place's row, which says the flow finished.
          await expect(dialog).toBeHidden();
          const row = page.getByRole("button", { name: `Set up answering here: ${place.name}`, exact: true });
          await expect(row).toBeFocused();
          await expect(page.locator(`#${await row.getAttribute("aria-describedby")}`)).toContainText("Set-up finished");
          const saved = await savedPlace(agent, place);
          expect(saved.setup).toMatchObject({ finished: true, topic: place.topic });
          // Try it's batch came from the check's route, so the agent counts the step as skipped
          // when Continue goes on.
          expect(saved.setup.done).toEqual({
            subject: "saved", sources: "saved", skills: "skipped", rules: "saved", "try-it": "skipped", "go-live": "saved",
          });
          expect(saved.brief).toContain(SUBJECT);
          expect(saved.status).toBe("practice");
        });
      });

      test("left at a step is reopened there from the place's row, with the keyboard", async ({ signedIn: page, agent }, testInfo) => {
        test.setTimeout(240000);
        const place = placeFor(testInfo, "Launch", size.width);
        await routeTheFlow(page, place);
        await heldToTheCheck(testInfo, async (found) => {
          const dialog = page.locator(SETUP);
          const submit = page.locator("#standin-setup-submit");
          await addPlace(page, place);
          await setUpHere(page, place);
          await expectStep(page, 1, "Subject");
          await tabTo(page, page.getByRole("textbox", { name: "Name of the new topic", exact: true }));
          await page.keyboard.type(place.topic);
          await page.keyboard.press("Tab");
          await page.keyboard.type("Launch dates and who to ask about them");
          await tabTo(page, submit);
          await page.keyboard.press("Enter");
          await expectStep(page, 2, "Sources");

          // Escape leaves the flow at Sources: the place's row takes the focus and says where.
          await page.keyboard.press("Escape");
          await expect(dialog).toBeHidden();
          await expect(page.locator("#standin-dialog")).toBeVisible();
          const row = page.getByRole("button", { name: `Continue set-up: ${place.name}`, exact: true });
          await expect(row).toBeFocused();
          await expect(page.locator(`#${await row.getAttribute("aria-describedby")}`)).toHaveText("Set-up at Sources (Subject saved).");
          await expect(page.locator("#standin-model-hint")).not.toContainText("Listing", { timeout: 30000 });
          await holdToTheCheck(page, testInfo, found, "Stand-in dialog: Where it listens, a set-up left at Sources", {
            root: "#standin-dialog", measure: standinLayout,
          });

          // Continue set-up reopens it at Sources, Subject saved.
          await page.keyboard.press("Enter");
          await expect(dialog).toBeVisible();
          await expectStep(page, 2, "Sources");
          await expect(page.locator("#standin-setup-announce")).toHaveText("Step 2 of 6: Sources.");
          const steps = page.getByRole("list", { name: "Steps", exact: true }).getByRole("listitem");
          await expect(steps.first()).toContainText("Saved");
          await holdToTheCheck(page, testInfo, found, "Set up answering: Sources, reopened");

          // Cancel leaves it again, where it was.
          await tabTo(page, dialog.getByRole("button", { name: "Cancel", exact: true }));
          await page.keyboard.press("Space");
          await expect(dialog).toBeHidden();
          await expect(row).toBeFocused();
          const saved = await savedPlace(agent, place);
          expect(saved.setup).toMatchObject({ step: "sources", finished: false, topic: place.topic, done: { subject: "saved" } });
        });
      });
    });
  }
});
