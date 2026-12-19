#!/usr/bin/env node
// Bundles and minifies the web UI's scripts for a release build, with source maps beside them.
//
//   ESBUILD_VERSION=0.25.5 node scripts/bundle-ui.mjs [OUT]
//
// OUT is target/ui-bundle by default. Build Proofkin with PROOFKIN_UI_BUNDLE=OUT to embed it;
// without that, the binary serves each script on its own, as in development. docs/develop.md
// says more.
//
// The scripts and their order are the <script> tags between the bundle markers in
// ui/index.html. They are classic scripts that share one global scope, so they are joined in
// that order, never wrapped or treated as modules: a bundle is what the browser ran before, in
// one file. Scripts run strict or sloppy by their own "use strict", so only neighbours of the
// same kind share a bundle. esbuild then minifies each bundle and chains the source map this
// script writes, so the browser's tools show the original files and lines.
//
// Then it measures a first load (#3183): the bundles and the other files the page loads (not
// source maps), brotli-compressed as src/ui/compress.rs sends them. Over FIRST_LOAD_BUDGET bytes,
// it fails.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import zlib from "node:zlib";

export const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const START = "<!-- bundled: scripts -->";
export const END = "<!-- /bundled -->";
/** The most a first load may send of the release page's static files (#3183). */
export const FIRST_LOAD_BUDGET = 1_000_000;
/** As src/ui/compress.rs sends a built-in file: MIN_COMPRESS_BYTES, STATIC_BROTLI and
 * BROTLI_WINDOW. */
export const MIN_COMPRESS_BYTES = 1024;
export const STATIC_BROTLI = 9;
export const BROTLI_WINDOW = 22;
const TAG = /^<script src="\/([a-z0-9][a-z0-9-]*\.js)\?v=\{\{version\}\}" defer><\/script>$/;
const LOADED = /<(?:script\b[^>]*\bsrc|link\b[^>]*\bhref)="\/([a-z0-9][a-z0-9.-]*)\?v=\{\{version\}\}"/g;
const STRICT = /^(?:\s|\/\/[^\n]*|\/\*[\s\S]*?\*\/)*(["'])use strict\1/;

/** The scripts ui/index.html loads between the bundle markers, in order. */
export function pageScripts(html) {
  const lines = html.split(/\r?\n/).map((line) => line.trim());
  const start = lines.indexOf(START);
  const end = lines.indexOf(END);
  if (start < 0 || end < start || lines.indexOf(START, start + 1) >= 0
    || lines.indexOf(END, end + 1) >= 0) {
    throw new Error(`ui/index.html must mark its scripts once, with ${START} and ${END}`);
  }
  const names = [];
  for (const line of lines.slice(start + 1, end)) {
    if (!line) continue;
    const tag = TAG.exec(line);
    if (!tag) throw new Error(`ui/index.html has more than script tags between the markers: ${line}`);
    names.push(tag[1]);
  }
  if (!names.length) throw new Error("ui/index.html has no scripts between the bundle markers");
  return names;
}

/** The files a script is made of, relative to the repository and with / between parts. */
export function scriptFiles(root, name) {
  // ui.rs serves /app.js as the files of ui/app/ joined in their names' order.
  if (name !== "app.js") return [`ui/${name}`];
  return fs.readdirSync(path.join(root, "ui", "app"))
    .filter((file) => file.endsWith(".js"))
    .sort()
    .map((file) => `ui/app/${file}`);
}

/** A file's text as the bundle holds it: no byte order mark, LF line ends, a final LF. */
export function normalized(text) {
  const plain = text.replace(/^\uFEFF/, "").replace(/\r\n/g, "\n");
  return plain.endsWith("\n") ? plain : `${plain}\n`;
}

export function isStrict(text) {
  return STRICT.test(text.replace(/^\uFEFF/, ""));
}

/** Reads the page's scripts and groups neighbours that run alike: [{ strict, files }]. */
export function groups(root) {
  const html = fs.readFileSync(path.join(root, "ui", "index.html"), "utf8");
  const out = [];
  for (const name of pageScripts(html)) {
    const files = scriptFiles(root, name).map((file) => ({
      path: file,
      text: normalized(fs.readFileSync(path.join(root, file), "utf8")),
    }));
    if (!files.length) throw new Error(`${name} has no files`);
    // A script made of several files runs strict or sloppy by its first file's prologue.
    const strict = isStrict(files[0].text);
    const last = out[out.length - 1];
    if (last && last.strict === strict) last.files.push(...files);
    else out.push({ strict, files });
  }
  return out;
}

const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

function vlq(value) {
  let rest = value < 0 ? (-value << 1) | 1 : value << 1;
  let out = "";
  do {
    let digit = rest & 31;
    rest >>>= 5;
    if (rest) digit |= 32;
    out += BASE64[digit];
  } while (rest);
  return out;
}

/**
 * Joins a group's files into one script, with a source map from each line back to its file.
 * `from` is the folder the joined script is written to: the map names the files relative to it.
 */
export function joined(root, group, from) {
  let text = group.strict ? '"use strict";\n' : "";
  const lines = group.strict ? [""] : [];
  let previous = [0, 0, 0];
  group.files.forEach((file, source) => {
    file.text.slice(0, -1).split("\n").forEach((line, row) => {
      const segments = [];
      let column = 0;
      for (const word of line.matchAll(/\S+/g)) {
        segments.push(vlq(word.index - column) + vlq(source - previous[0])
          + vlq(row - previous[1]) + vlq(word.index - previous[2]));
        column = word.index;
        previous = [source, row, word.index];
      }
      lines.push(segments.join(","));
    });
    // A semicolon on a line of its own ends a file's last statement before the next file.
    text += `${file.text};\n`;
    lines.push("");
  });
  const map = {
    version: 3,
    sources: group.files.map((file) => path.relative(from, path.join(root, file.path))
      .split(path.sep).join("/")),
    sourcesContent: group.files.map((file) => file.text),
    names: [],
    mappings: lines.join(";"),
  };
  return { text, map };
}

/**
 * Writes the bundles into `out` with esbuild, and their names in order into scripts.txt; fails
 * when a first load would send more than `budget` bytes of static files. Returns the bundles
 * and what a first load sends.
 */
export async function bundle({ root = ROOT, out, esbuild, budget = FIRST_LOAD_BUDGET }) {
  const work = `${out}-work`;
  for (const dir of [out, work]) {
    fs.rmSync(dir, { recursive: true, force: true });
    fs.mkdirSync(dir, { recursive: true });
  }
  const parts = groups(root).map((group, index) => ({ group, name: `bundle-${index + 1}.js` }));
  for (const { group, name } of parts) {
    const { text, map } = joined(root, group, work);
    const inline = Buffer.from(JSON.stringify(map)).toString("base64");
    fs.writeFileSync(path.join(work, name),
      `${text}//# sourceMappingURL=data:application/json;base64,${inline}\n`);
  }
  await esbuild.build({
    absWorkingDir: root,
    entryPoints: parts.map(({ name }) => path.join(work, name)),
    outdir: out,
    bundle: false,
    minify: true,
    treeShaking: false,
    sourcemap: "linked",
    charset: "utf8",
    logLevel: "warning",
  });
  for (const { group, name } of parts) {
    const script = fs.readFileSync(path.join(out, name), "utf8");
    if (isStrict(script) !== group.strict) {
      throw new Error(`${name} must run ${group.strict ? "strict" : "sloppy"}, as its files do`);
    }
    if (!script.includes(`//# sourceMappingURL=${name}.map`)) {
      throw new Error(`${name} doesn't link its source map`);
    }
    // Name each file from the repository's root, as ui/plan-text.js, whatever OUT is.
    const mapFile = path.join(out, `${name}.map`);
    const map = JSON.parse(fs.readFileSync(mapFile, "utf8"));
    map.sources = map.sources.map((source) => path.relative(root, path.resolve(out, source))
      .split(path.sep).join("/"));
    const expected = group.files.map((file) => file.path);
    const missing = expected.filter((file) => !map.sources.includes(file));
    const strange = map.sources.filter((file) => !expected.includes(file));
    if (missing.length || strange.length
      || (map.sourcesContent || []).filter((content) => content != null).length !== map.sources.length) {
      throw new Error(`${name}.map must map back to ${expected.join(", ")} with their text; `
        + `it has ${map.sources.join(", ")}`);
    }
    fs.writeFileSync(mapFile, JSON.stringify(map));
  }
  fs.writeFileSync(path.join(out, "scripts.txt"), parts.map(({ name }) => `${name}\n`).join(""));
  fs.rmSync(work, { recursive: true, force: true });
  const load = firstLoad(root, out);
  const sent = load.reduce((sum, file) => sum + file.sent, 0);
  if (sent > budget) {
    throw new Error(`a first load sends ${sent} bytes of static files, brotli-compressed, over `
      + `the ${budget} bytes #3183 allows: ${load.map((file) => `${file.name} ${file.sent}`).join(", ")}`);
  }
  return {
    bundles: parts.map(({ group, name }) => ({ name, strict: group.strict, files: group.files.length })),
    firstLoad: load,
  };
}

/**
 * The files the release page loads besides its bundles: those its tags outside the bundle
 * markers ask for by the release's version, such as app.css. Not source maps.
 */
export function otherFiles(html) {
  const start = html.indexOf(START);
  const end = html.indexOf(END, start);
  if (start < 0 || end < 0) throw new Error(`ui/index.html must mark its scripts with ${START} and ${END}`);
  const rest = html.slice(0, start) + html.slice(end + END.length);
  return [...rest.matchAll(LOADED)].map((tag) => tag[1]).filter((name) => !name.endsWith(".map"));
}

/** The bytes `body`, a built-in file, sends to a browser that accepts brotli: what
 * src/ui/compress.rs sends, the file as it is when it is small or doesn't shrink. */
export function sentBytes(body) {
  if (body.length < MIN_COMPRESS_BYTES) return body.length;
  const packed = zlib.brotliCompressSync(body, {
    params: {
      [zlib.constants.BROTLI_PARAM_QUALITY]: STATIC_BROTLI,
      [zlib.constants.BROTLI_PARAM_LGWIN]: BROTLI_WINDOW,
      [zlib.constants.BROTLI_PARAM_SIZE_HINT]: body.length,
    },
  });
  return Math.min(packed.length, body.length);
}

/**
 * What a first load of the release page sends of its static files: each bundle in `out`, in
 * scripts.txt's order, and each other file the page loads, with its size and the bytes it
 * sends: [{ name, size, sent }].
 */
export function firstLoad(root, out) {
  const html = fs.readFileSync(path.join(root, "ui", "index.html"), "utf8");
  const bundles = fs.readFileSync(path.join(out, "scripts.txt"), "utf8").split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .map((name) => ({ name, body: fs.readFileSync(path.join(out, name)) }));
  const others = otherFiles(html).map((name) => ({
    name,
    body: Buffer.concat(scriptFiles(root, name).map((file) => fs.readFileSync(path.join(root, file)))),
  }));
  return [...bundles, ...others].map(({ name, body }) => ({ name, size: body.length, sent: sentBytes(body) }));
}

/** Loads the pinned esbuild, installing it under target/ the first time. */
function pinnedEsbuild(root, version) {
  const dir = path.join(root, "target", "ui-bundle-tools", `esbuild-${version}`);
  const installed = path.join(dir, "node_modules", "esbuild", "package.json");
  const have = () => fs.existsSync(installed)
    && JSON.parse(fs.readFileSync(installed, "utf8")).version === version;
  if (!have()) {
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, "package.json"), '{ "private": true }\n');
    const install = spawnSync(
      `npm install --prefix "${dir}" --no-save --no-package-lock --no-audit --no-fund `
        + `esbuild@${version}`,
      { cwd: root, shell: true, stdio: "inherit" },
    );
    if (install.status !== 0 || !have()) throw new Error(`could not install esbuild ${version}`);
  }
  const esbuild = createRequire(path.join(dir, "package.json"))("esbuild");
  if (esbuild.version !== version) {
    throw new Error(`esbuild is ${esbuild.version}, not the pinned ${version}`);
  }
  return esbuild;
}

async function main() {
  const version = process.env.ESBUILD_VERSION || "";
  if (!/^\d+\.\d+\.\d+$/.test(version)) {
    throw new Error("set ESBUILD_VERSION to the esbuild release to bundle with, such as 0.25.5");
  }
  const out = path.resolve(ROOT, process.argv[2] || path.join("target", "ui-bundle"));
  const made = await bundle({ root: ROOT, out, esbuild: pinnedEsbuild(ROOT, version) });
  for (const { name, strict, files } of made.bundles) {
    console.log(`${name}: ${files} files, ${strict ? "strict" : "sloppy"}`);
  }
  console.log(`Bundled the web UI's scripts into ${path.relative(ROOT, out) || "."}`);
  for (const { name, size, sent } of made.firstLoad) {
    console.log(`  ${name}: ${size} bytes, sent as ${sent} with brotli`);
  }
  const size = made.firstLoad.reduce((sum, file) => sum + file.size, 0);
  const sent = made.firstLoad.reduce((sum, file) => sum + file.sent, 0);
  console.log(`A first load sends ${sent} bytes of static files (${size} as they are), `
    + `within the ${FIRST_LOAD_BUDGET} #3183 allows.`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main().catch((error) => {
    console.error(`bundle-ui: ${error.message}`);
    process.exit(1);
  });
}
