// What breaks the page, whatever screen a test opens (#3183): an uncaught error or promise
// rejection in the page (Playwright's pageerror), and a script of the page that fails to load
// (an HTTP error, or a request that fails other than by being cancelled). Either fails the
// test, so a bundle that builds but breaks the page (ux.yml checks the bundle a release serves)
// fails the UX check. Console errors don't fail it: Chromium logs expected failed requests (a
// 404, an offline test peer) as console errors. They are listed in the test's output.
//
// fixtures.mjs watches the context of each test's `page`; a test that makes a context of its
// own watches it with the `pageErrors` fixture's watch().

/** A request a navigation or a closed page cancelled, which no broken script causes. */
const CANCELLED = /ERR_ABORTED|NS_BINDING_ABORTED|cancelled/i;

/** The page's address without its query, which holds the sign-in token. */
function where(page) {
  try {
    const url = new URL(page.url());
    return `${url.origin}${url.pathname}`;
  } catch {
    return "the page";
  }
}

/** A script's address without its query (?v=, the version). */
function scriptName(url) {
  try {
    const parsed = new URL(url);
    return `${parsed.origin}${parsed.pathname}`;
  } catch {
    return url;
  }
}

/** An error's message and the first lines of its stack. */
function describe(error) {
  const stack = (error?.stack || "").split("\n").slice(0, 6).join("\n");
  const message = error?.message || String(error);
  return stack.includes(message) ? stack : `${message}${stack ? `\n${stack}` : ""}`;
}

export class PageErrors {
  constructor() {
    /** What fails the test, in the order it happened. */
    this.failures = [];
    /** Console errors, each with how often it was logged: listed, never failing. */
    this.console = new Map();
    this.pages = new WeakSet();
  }

  /** Watches every page of `context`, those open now and those it opens later. */
  watch(context) {
    context.on("page", (page) => this.watchPage(page));
    for (const page of context.pages()) this.watchPage(page);
    return context;
  }

  watchPage(page) {
    if (this.pages.has(page)) return;
    this.pages.add(page);
    page.on("pageerror", (error) => {
      this.failures.push(`an uncaught error on ${where(page)}: ${describe(error)}`);
    });
    page.on("response", (response) => {
      const request = response.request();
      if (request.resourceType() === "script" && response.status() >= 400) {
        this.failures.push(`the script ${scriptName(request.url())} failed to load: HTTP ${response.status()}`);
      }
    });
    page.on("requestfailed", (request) => {
      const reason = request.failure()?.errorText ?? "failed";
      if (request.resourceType() === "script" && !CANCELLED.test(reason)) {
        this.failures.push(`the script ${scriptName(request.url())} failed to load: ${reason}`);
      }
    });
    page.on("console", (message) => {
      if (message.type() !== "error") return;
      const { url, lineNumber } = message.location() ?? {};
      const at = url ? ` (${scriptName(url)}:${lineNumber + 1})` : "";
      const line = `${message.text()}${at}`;
      this.console.set(line, (this.console.get(line) ?? 0) + 1);
    });
  }

  /** The console errors, one line each, with a count when logged more than once. */
  consoleLines() {
    return [...this.console].map(([line, n]) => (n > 1 ? `${line} (×${n})` : line));
  }

  /** Lists the console errors in the test's output, then fails the test on what broke the page. */
  async report(testInfo) {
    const logged = this.consoleLines();
    if (logged.length) {
      console.log(`Console errors in ${testInfo.titlePath.slice(1).join(" › ")}, listed, not failing:\n`
        + logged.map((line) => `  ${line}`).join("\n"));
      await testInfo.attach("console-errors", { body: logged.join("\n"), contentType: "text/plain" });
    }
    if (this.failures.length) {
      await testInfo.attach("page-errors", { body: this.failures.join("\n\n"), contentType: "text/plain" });
      throw new Error(`the page broke: ${this.failures.length} uncaught error(s) or script(s) that failed to load\n`
        + this.failures.map((failure) => `- ${failure}`).join("\n"));
    }
  }
}
