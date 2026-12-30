// Knowledge's New topic at a 961 × 920 window (#4594): the empty form shows whole, its buttons
// covering none of it; one row says where the text comes from, and the dialog keeps its height
// whichever is chosen; a file is chosen or dropped in the dialog's own drop area; a problem takes
// its hint's place, and the footer links each when there are more; and, once saved, the topic
// opens, another starts or the dialog closes. The empty form's screenshots are attached to the
// test results as new-topic-empty-961x920-light and new-topic-empty-961x920-dark.
import { existsSync } from "node:fs";
import { chromium } from "@playwright/test";
import { test, expect } from "../ux/fixtures.mjs";

// Windows workers without a Playwright browser download can use the installed Edge.
if (process.platform === "win32" && !existsSync(chromium.executablePath())) {
  test.use({ channel: "msedge" });
}
test.use({ viewport: { width: 961, height: 920 } });

const SOURCES = ["Write it", "A file", "A link"];

async function openNewTopic(page) {
  await page.locator("#kb-new-btn").click();
  const dialog = page.locator("#kb-new-dialog");
  await expect(dialog).toBeVisible();
  await expect(dialog.locator("#kb-new-sharing input:checked")).toHaveCount(1);
  return dialog;
}

const source = (dialog, name) => dialog.getByRole("radio", { name, exact: true });

/** What of `selectors` in `dialog` isn't in view as it stands: outside the dialog's visible box
 * or the window, or under its sticky buttons. */
const outOfView = (dialog, selectors) => dialog.evaluate((node, all) => {
  const box = node.getBoundingClientRect();
  const footer = node.querySelector(".dialog-footer");
  return all.flatMap((selector) => {
    const part = node.querySelector(selector);
    const r = part?.getBoundingClientRect();
    if (!r?.width || !r.height) return [`${selector} isn't shown`];
    const end = footer.contains(part) ? box.bottom : footer.getBoundingClientRect().top;
    const [top, bottom] = [Math.max(0, box.top), Math.min(innerHeight, end)];
    return r.top < top - 0.5 || r.bottom > bottom + 0.5
      ? [`${selector} is at ${Math.round(r.top)}-${Math.round(r.bottom)} px, in view ${Math.round(top)}-${Math.round(bottom)} px`] : [];
  });
}, selectors);

/** Drops a file on `selector`, as a drag from outside the browser does: what the page let the
 * browser do with it. */
const dropFile = (page, selector, name, text) => page.locator(selector).evaluate((node, file) => {
  const dataTransfer = new DataTransfer();
  dataTransfer.items.add(new File([file.text], file.name));
  const send = (type) => !node.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer }));
  return { over: send("dragover"), drop: send("drop") };
}, { name, text });

test.describe("New topic at 961 × 920", () => {
  test("the empty form shows whole without scrolling, its buttons covering none of it", async ({ signedIn: page }, testInfo) => {
    const dialog = await openNewTopic(page);
    await expect(source(dialog, "Write it")).toBeChecked();
    const { content, shown } = await dialog.evaluate((node) => ({ content: node.scrollHeight, shown: node.clientHeight }));
    const { colorScheme } = testInfo.project.use;
    await testInfo.attach(`new-topic-empty-961x920-${colorScheme}`, { body: await page.screenshot(), contentType: "image/png" });
    expect(content, "the dialog has nothing to scroll").toBeLessThanOrEqual(shown);
    expect(await outOfView(dialog, [
      "#kb-new-h", "#kb-new-name", "#kb-new-name-hint", "#kb-new-from", ".md-switch-bar", "#kb-new-text", "#kb-new-text-size",
      ".sharing-row", "#kb-new-sharing-personal", "#kb-new-cancel", "#kb-new-submit",
    ])).toEqual([]);
    // Every choice of the sharing row too, and what the chosen one does.
    for (const part of await dialog.locator("#kb-new-sharing :is(label, p):visible").all()) {
      const box = await part.boundingBox();
      const footer = await dialog.locator(".dialog-footer").boundingBox();
      expect(box.y + box.height, await part.textContent()).toBeLessThanOrEqual(footer.y + 0.5);
    }
  });

  test("the source is one row of options with names of their own, moved through with the arrow keys", async ({ signedIn: page }) => {
    const dialog = await openNewTopic(page);
    const group = dialog.getByRole("group", { name: "Where its text comes from" });
    await expect(group.getByRole("radio")).toHaveCount(3);
    const boxes = await Promise.all(SOURCES.map((name) => group.locator("label", { hasText: name }).boundingBox()));
    expect(new Set(boxes.map((b) => Math.round(b.y))).size, "all on one line").toBe(1);
    for (const [i, b] of boxes.entries()) {
      expect(b.height, SOURCES[i]).toBeGreaterThanOrEqual(24);
      if (i) expect(b.x, `${SOURCES[i]} is after ${SOURCES[i - 1]}`).toBeGreaterThanOrEqual(boxes[i - 1].x + boxes[i - 1].width);
    }

    const controls = (name) => Promise.all(["button", "radio", "tab", "checkbox", "textbox"].map((role) => dialog.getByRole(role, { name, exact: true }).count()))
      .then((counts) => counts.reduce((a, b) => a + b));
    expect(await controls("Write"), "the editor's switch says Edit, the source Write it").toBe(0);
    for (const name of [...SOURCES, "Edit", "Preview"]) expect(await controls(name), name).toBe(1);

    // From Name, Tab goes to the source, once; the arrow keys choose, with the focus shown.
    await dialog.locator("#kb-new-name").focus();
    await page.keyboard.press("Tab");
    await expect(source(dialog, "Write it")).toBeFocused();
    await page.keyboard.press("ArrowRight");
    await expect(source(dialog, "A file")).toBeChecked();
    await expect(source(dialog, "A file")).toBeFocused();
    const outline = await group.locator("label", { hasText: "A file" }).evaluate((label) => getComputedStyle(label).outlineStyle);
    expect(outline, "the option shows its focus").toBe("solid");
    await page.keyboard.press("Tab");
    await expect(dialog.getByRole("button", { name: "Choose a file" }), "past the text box, which isn't shown").toBeFocused();
  });

  test("the dialog keeps its height, within 16 px, whichever source is chosen", async ({ signedIn: page }, testInfo) => {
    const dialog = await openNewTopic(page);
    const heights = {};
    for (const [name, part] of [["Write it", "#kb-new-text"], ["A file", "#kb-new-drop"], ["A link", "#kb-new-link"]]) {
      await source(dialog, name).check();
      for (const other of ["#kb-new-text", "#kb-new-drop", "#kb-new-link"]) {
        await expect(dialog.locator(other)).toBeVisible({ visible: other === part });
      }
      heights[name] = (await dialog.boundingBox()).height;
      expect(await outOfView(dialog, [part, ".sharing-row", "#kb-new-submit"]), name).toEqual([]);
      await testInfo.attach(name, { body: await page.screenshot(), contentType: "image/png" });
    }
    console.log(`New topic's height: ${JSON.stringify(heights)}`);
    const all = Object.values(heights);
    expect(Math.max(...all) - Math.min(...all), JSON.stringify(heights)).toBeLessThanOrEqual(16);
  });

  test("a file chosen or dropped shows its name and size until Remove", async ({ signedIn: page }, testInfo) => {
    const dialog = await openNewTopic(page);
    await source(dialog, "A file").check();
    await expect(dialog.locator('input[type="file"]'), "the browser's own control isn't shown").toBeHidden();
    const button = dialog.getByRole("button", { name: "Choose a file" });
    const chosen = dialog.locator("#kb-new-file-chosen");
    const remove = dialog.getByRole("button", { name: "Remove", exact: true });
    await expect(remove).toBeHidden();

    // Chosen with the keyboard, through the browser's own picker.
    await button.focus();
    const picker = page.waitForEvent("filechooser");
    await page.keyboard.press("Enter");
    await (await picker).setFiles({ name: "handbook.md", mimeType: "text/markdown", buffer: Buffer.alloc(2048, "a") });
    await expect(chosen).toHaveText("handbook.md, 2 KiB");
    await testInfo.attach("chosen", { body: await page.screenshot(), contentType: "image/png" });
    await remove.click();
    await expect(chosen).toHaveText("");
    await expect(remove).toBeHidden();
    await expect(button).toBeFocused();
    expect(await dialog.locator("#kb-new-file").evaluate((input) => input.files.length)).toBe(0);

    // Dropped beside the area, the browser doesn't open it and it isn't chosen; on it, it is.
    expect(await dropFile(page, "#kb-new-name", "stray.md", "Stray")).toEqual({ over: true, drop: true });
    await expect(chosen).toHaveText("");
    expect(await dropFile(page, "#kb-new-drop", "release.txt", "b".repeat(3 * 1024))).toEqual({ over: true, drop: true });
    await expect(chosen).toHaveText("release.txt, 3 KiB");
    expect(await dialog.locator("#kb-new-file").evaluate((input) => input.files[0].name)).toBe("release.txt");

    // It counts as unsaved: Escape asks.
    await page.keyboard.press("Escape");
    await expect(page.locator("#confirm-h")).toHaveText("Discard this topic?");
    await page.locator("#confirm-cancel").click();
    await expect(chosen).toHaveText("release.txt, 3 KiB");
    await expect(button).toBeFocused();
    await remove.click();
    await expect(chosen).toHaveText("");
  });

  test("a bad name says so in place of its hint as the field is left, and never holds up Cancel", async ({ signedIn: page }, testInfo) => {
    let dialog = await openNewTopic(page);
    const name = dialog.locator("#kb-new-name");
    const hint = dialog.locator("#kb-new-name-hint");
    const problem = dialog.locator("#kb-new-name-problem");
    const rule = "Use letters, digits, '-', '_' and '.', not starting with '.'.";
    await name.pressSequentially("my topic");
    await expect(problem, "not while it is typed").toHaveCount(0);
    await page.keyboard.press("Tab");
    await expect(problem).toHaveText(rule);
    await expect(hint).toBeHidden();
    await expect(name).toHaveAccessibleDescription(rule);
    await expect(name).toHaveAttribute("aria-invalid", "true");
    await expect(dialog.locator("#kb-new-problems")).toHaveText("");
    await testInfo.attach("bad-name", { body: await page.screenshot(), contentType: "image/png" });
    await name.fill("my-topic");
    await expect(problem).toHaveCount(0);
    await expect(hint).toBeVisible();
    await expect(name).not.toHaveAttribute("aria-invalid", "true");

    // One click on Cancel is enough, from a bad name (it asks) and from an empty one (it closes).
    await name.fill("my topic");
    await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(page.locator("#confirm-h")).toHaveText("Discard this topic?");
    await page.locator("#confirm-ok").click();
    await expect(dialog).toBeHidden();
    dialog = await openNewTopic(page);
    await expect(name).toBeFocused();
    await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(dialog).toBeHidden();
  });

  test("two problems on Save are counted in the footer, with a link to each", async ({ signedIn: page }, testInfo) => {
    const dialog = await openNewTopic(page);
    await dialog.locator("#kb-new-text").fill("Ship it on Friday.");
    await dialog.getByRole("radio", { name: "Named peers", exact: true }).check();
    const save = dialog.getByRole("button", { name: "Save topic" });
    await save.click();
    const footer = dialog.locator("#kb-new-problems");
    await expect(footer).toHaveText("2 problems: Name, Who gets it");
    await expect(footer).toHaveRole("status");
    await expect(dialog.locator("#kb-new-name")).toBeFocused();
    await expect(dialog.locator("#kb-new-sharing-error")).toHaveText("Pick at least one peer or squad, or choose another scope.");
    await testInfo.attach("two-problems", { body: await page.screenshot(), contentType: "image/png" });

    // Each link shows its field above the buttons, wherever the dialog was scrolled.
    const pick = "#kb-new-sharing-peers input";
    for (const [link, field, away] of [["Who gets it", pick, 0], ["Name", "#kb-new-name", 1e6]]) {
      await dialog.evaluate((node, top) => { node.scrollTop = top; }, away);
      await footer.getByRole("link", { name: link, exact: true }).click();
      await expect(dialog.locator(field).first()).toBeFocused();
      expect(await outOfView(dialog, [field, "#kb-new-submit"]), link).toEqual([]);
    }
    await dialog.locator("#kb-new-name").fill("release");
    await expect(footer, "one is left, which says it by itself").toHaveText("");
    await dialog.locator(pick).first().check();
    await expect(dialog.locator("#kb-new-sharing-error")).toHaveText("");
  });

  test("Personal says that the scope became Private", async ({ signedIn: page }) => {
    const dialog = await openNewTopic(page);
    await expect(dialog.getByRole("radio", { name: "Own peers", exact: true })).toBeChecked();
    await dialog.getByRole("checkbox", { name: "Personal", exact: true }).check();
    await expect(dialog.getByRole("radio", { name: "Private", exact: true })).toBeChecked();
    const notice = dialog.locator("#kb-new-sharing-personal-notice");
    await expect(notice).toHaveText("Scope changed from Own peers to Private.");
    await expect(notice).toHaveRole("status");
    expect(await outOfView(dialog, ["#kb-new-sharing-personal-notice"])).toEqual([]);
  });

  test("the preview shows headings by their size, and code without ligatures", async ({ signedIn: page }) => {
    const dialog = await openNewTopic(page);
    await dialog.locator("#kb-new-text").fill("# Release\n\n## Steps\n\nPlain text, then `build --> ship`.");
    await dialog.getByRole("radio", { name: "Preview", exact: true }).click();
    const preview = dialog.locator("#kb-new-text-preview");
    const size = (node) => node.evaluate((n) => parseFloat(getComputedStyle(n).fontSize));
    const first = await size(preview.getByRole("heading", { name: "Release", exact: true }));
    const second = await size(preview.getByRole("heading", { name: "Steps", exact: true }));
    const plain = await size(preview.locator("p", { hasText: "Plain text" }));
    expect(first).toBeGreaterThan(second);
    expect(second).toBeGreaterThan(plain);
    const code = preview.locator("code");
    await expect(code).toHaveText("build --> ship");
    expect(await code.evaluate((n) => getComputedStyle(n).fontVariantLigatures)).toBe("none");
  });

  test("once saved, New topic starts an empty form, Open topic opens the topic and Close lists it", async ({ signedIn: page }, testInfo) => {
    const dialog = await openNewTopic(page);
    const choice = (name) => dialog.getByRole("button", { name, exact: true });
    // The worker's agent keeps its topics: a name of each run's own is never asked about.
    const topic = (kind) => `ux-${kind}-${testInfo.workerIndex}-${testInfo.repeatEachIndex}`;
    const save = async (name) => {
      await dialog.locator("#kb-new-name").fill(name);
      await dialog.locator("#kb-new-text").fill(`About ${name}`);
      await choice("Save topic").click();
      await expect(dialog.locator("#kb-new-result")).toContainText(`Saved ${name}`);
      for (const name of ["Close", "New topic", "Open topic"]) await expect(choice(name)).toBeVisible();
      await expect(dialog.locator("#kb-new-submit")).toBeHidden();
    };

    await save(topic("first"));
    await testInfo.attach("saved", { body: await page.screenshot(), contentType: "image/png" });
    await choice("New topic").click();
    await expect(dialog.locator("#kb-new-name")).toBeFocused();
    await expect(dialog.locator("#kb-new-name")).toHaveValue("");
    await expect(dialog.locator("#kb-new-text")).toHaveValue("");
    await expect(dialog.locator("#kb-new-result")).toHaveText("");

    await save(topic("second"));
    await choice("Open topic").click();
    await expect(dialog).toBeHidden();
    await expect(page.locator("#run-dialog")).toBeVisible();
    await expect(page.locator("#run-h")).toHaveText(`Knowledge: ${topic("second")}`);
    await expect(page.locator("#run-report")).toContainText(`About ${topic("second")}`);
    await page.locator("#run-close").click();
    await expect(page.locator("#run-dialog")).toBeHidden();

    await openNewTopic(page);
    await save(topic("third"));
    await choice("Close").click();
    await expect(dialog).toBeHidden();
    await expect(page.locator("#kb-new-btn")).toBeFocused();
    for (const kind of ["first", "second", "third"]) {
      await expect(page.locator(`#kb-list [data-topic="${topic(kind)}"]`)).toBeVisible();
    }
  });
});
