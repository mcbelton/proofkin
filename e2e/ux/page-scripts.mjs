// The scripts the page runs, read back to the files of ui/ (#3183). A build from source serves
// each script ui/index.html names on its own (/app.js is ui/app/'s parts joined in their names'
// order, as src/ui.rs serves it). A release build, and the UX check's (ux.yml), serves them
// bundled and minified (scripts/bundle-ui.mjs, PROOFKIN_UI_BUNDLE), each bundle with a source
// map beside it that holds the files it was made from. Either way the files read are checked
// against ui/ as it is, so what a test reads is what the page runs.
import fs from "node:fs";
import path from "node:path";
import { ROOT, normalized, pageScripts, scriptFiles } from "../../scripts/bundle-ui.mjs";

/** The folder of the bundle the check's binary embeds, as PROOFKIN_UI_BUNDLE names it to the
 * build (ux.yml sets it for both), or null for a build that serves each script on its own. */
export function bundleDir() {
  const dir = (process.env.PROOFKIN_UI_BUNDLE || "").trim();
  return dir ? path.resolve(ROOT, dir) : null;
}

/** The bundles in `dir`, in the order the page loads them (its scripts.txt). */
export function bundleNames(dir) {
  return fs.readFileSync(path.join(dir, "scripts.txt"), "utf8")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

/** The scripts between ui/index.html's bundle markers, each served on its own without a bundle. */
export function separateScripts() {
  return pageScripts(fs.readFileSync(path.join(ROOT, "ui", "index.html"), "utf8"));
}

/** The files of ui/ the separate scripts are made of, from the repository's root, in order. */
export function separateFiles() {
  return separateScripts().flatMap((name) => scriptFiles(ROOT, name));
}

/** A file of the repository as the bundle holds it, or null when there is none. */
function repoFile(file) {
  if (!/^ui\/(?:[\w-][\w.-]*\/)*[\w-][\w.-]*\.js$/.test(file)) return null;
  const full = path.join(ROOT, ...file.split("/"));
  return fs.existsSync(full) ? fs.readFileSync(full, "utf8") : null;
}

const unix = (text) => text.replace(/\r\n/g, "\n");

/** Each script the page loads by its src, in order: its path, the text the agent serves (null if
 * it didn't), and the source map the text links to, if it links to one by address. */
export async function servedScripts(page) {
  return page.evaluate(async () => Promise.all([...document.scripts].filter((s) => s.src).map(async (s) => {
    const url = new URL(s.src);
    const res = await fetch(url);
    const text = res.ok ? await res.text() : null;
    const link = text === null ? null : /\/\/# sourceMappingURL=(\S+)\s*$/.exec(text);
    let map = null;
    if (link && !link[1].startsWith("data:")) {
      const mapRes = await fetch(new URL(link[1], url));
      map = mapRes.ok ? await mapRes.json().catch(() => null) : null;
    }
    return { path: url.pathname, text, map };
  })));
}

/**
 * The files of ui/ the page runs, each { file, text } (file from the repository's root, text as
 * it is in ui/), and a failure ({ element, measurement }) for each script the page loads that
 * isn't files of ui/ as they are: a script that isn't in ui/, one the agent didn't serve, a
 * separate script whose text isn't its files', or a bundle whose map doesn't hold ui/'s files.
 */
export async function pageSources(page) {
  const scripts = [];
  const failures = [];
  for (const { path: served, text, map } of await servedScripts(page)) {
    if (text === null) {
      failures.push({ element: served, measurement: "the agent didn't serve this script of the page" });
      continue;
    }
    if (map) {
      const { sources, sourcesContent } = map;
      if (!Array.isArray(sources) || !Array.isArray(sourcesContent) || sources.length !== sourcesContent.length) {
        failures.push({ element: served, measurement: "its source map doesn't hold the text of the files it was made from" });
        continue;
      }
      sources.forEach((file, i) => {
        const own = repoFile(file);
        if (own === null) {
          failures.push({ element: served, measurement: `it was made from ${file}, which isn't a script of ui/` });
        } else if (normalized(own) !== sourcesContent[i]) {
          failures.push({ element: served, measurement: `it was made from other text than ${file}` });
        } else {
          scripts.push({ file, text: own });
        }
      });
      continue;
    }
    const name = served.slice(1);
    const known = name === "app.js" || (/^[\w-][\w.-]*\.js$/.test(name) && fs.existsSync(path.join(ROOT, "ui", name)));
    const files = known ? scriptFiles(ROOT, name) : [];
    if (!files.length) {
      failures.push({ element: served, measurement: "the page runs a script that isn't in ui/" });
      continue;
    }
    const parts = files.map((file) => ({ file, text: repoFile(file) ?? "" }));
    if (unix(parts.map((p) => p.text).join("")) !== unix(text)) {
      failures.push({ element: served, measurement: `the agent serves other text than ${files.join(", ")}` });
      continue;
    }
    scripts.push(...parts);
  }
  return { scripts, failures };
}
