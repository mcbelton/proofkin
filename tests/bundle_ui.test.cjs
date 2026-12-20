// Cases for scripts/bundle-ui.mjs, which bundles the web UI's scripts for a release build:
// it bundles exactly the scripts ui/index.html loads, in order, and /app.js's parts as ui.rs
// joins them; it keeps strict and sloppy scripts apart; its source map takes every line back
// to its file; and it refuses an esbuild result that runs differently or lost the files. The
// real esbuild needs the network, so a stand-in copies each bundle through as esbuild would.
// tests/ui.rs runs this with node.
const assert = require("node:assert");
const fs = require("node:fs");
const { SourceMap } = require("node:module");
const os = require("node:os");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const root = path.join(__dirname, "..");

// Copies each joined script through as esbuild does with minify off: the inline map comes
// out as a linked .map file whose sources are relative to the output folder.
function fakeEsbuild(change = (text) => text, sources = (map) => map.sources) {
  return {
    async build(options) {
      fs.mkdirSync(options.outdir, { recursive: true });
      for (const entry of options.entryPoints) {
        const name = path.basename(entry);
        const text = fs.readFileSync(entry, "utf8");
        const at = text.lastIndexOf("//# sourceMappingURL=data:application/json;base64,");
        const map = JSON.parse(Buffer.from(text.slice(at).split(",")[1], "base64").toString());
        map.sources = sources(map).map((source) => path.relative(options.outdir,
          path.resolve(path.dirname(entry), source)).split(path.sep).join("/"));
        fs.writeFileSync(path.join(options.outdir, name),
          `${change(text.slice(0, at))}//# sourceMappingURL=${name}.map\n`);
        fs.writeFileSync(path.join(options.outdir, `${name}.map`), JSON.stringify(map));
      }
    },
  };
}

async function main() {
  const ui = await import(pathToFileURL(path.join(root, "scripts", "bundle-ui.mjs")).href);
  const html = fs.readFileSync(path.join(root, "ui", "index.html"), "utf8");

  // Every script the page loads is between the markers, in the page's order.
  const tags = [...html.matchAll(/<script src="\/([^"?]+)\?v=\{\{version\}\}" defer>/g)]
    .map((tag) => tag[1]);
  const scripts = ui.pageScripts(html);
  assert.deepStrictEqual(scripts, tags);
  assert.ok(scripts.includes("app.js") && scripts.length > 40, scripts.join(" "));

  // Markers missing, doubled, or around anything but script tags are refused.
  assert.throws(() => ui.pageScripts(html.replace(ui.START, "")), /must mark its scripts once/);
  assert.throws(() => ui.pageScripts(html.replace(ui.END, `${ui.END}\n${ui.END}`)),
    /must mark its scripts once/);
  assert.throws(() => ui.pageScripts(html.replace(ui.START, `${ui.START}\n<script>x()</script>`)),
    /more than script tags/);

  // /app.js's parts, in the order src/ui.rs joins them.
  const rust = fs.readFileSync(path.join(root, "src", "ui.rs"), "utf8");
  const app = rust.slice(rust.indexOf("const APP_JS"), rust.indexOf(");", rust.indexOf("const APP_JS")));
  const appParts = [...app.matchAll(/include_str!\("\.\.\/(ui\/app\/[^"]+)"\)/g)].map((m) => m[1]);
  assert.deepStrictEqual(ui.scriptFiles(root, "app.js"), appParts);

  // Strictness comes from the prologue only, after comments.
  assert.ok(ui.isStrict('// x\n/* y */\n"use strict";\nf();\n'));
  assert.ok(ui.isStrict("\uFEFF'use strict';"));
  assert.ok(!ui.isStrict('f();\n"use strict";\n'));
  assert.ok(!ui.isStrict('(function () {\n  "use strict";\n})();\n'));

  // The groups hold every file once, in order; neighbours differ in strictness, and each
  // group's files run as the group does.
  const groups = ui.groups(root);
  assert.deepStrictEqual(groups.flatMap((group) => group.files.map((file) => file.path)),
    scripts.flatMap((name) => ui.scriptFiles(root, name)));
  groups.forEach((group, index) => {
    if (index) assert.notStrictEqual(group.strict, groups[index - 1].strict);
    for (const name of scripts) {
      const files = ui.scriptFiles(root, name);
      if (group.files.some((file) => file.path === files[0])) {
        const first = fs.readFileSync(path.join(root, files[0]), "utf8");
        assert.strictEqual(ui.isStrict(first), group.strict, name);
      }
    }
  });
  assert.ok(groups.some((group) => group.strict) && groups.some((group) => !group.strict));

  // The joined text runs strict only when its group does, and its map takes each line's
  // words back to the same words in their own file.
  let checked = 0;
  for (const group of groups) {
    const from = path.join(root, "target", "ui-bundle-work");
    const { text, map } = ui.joined(root, group, from);
    assert.strictEqual(ui.isStrict(text), group.strict);
    assert.strictEqual(text.includes("\r"), false);
    const lookup = new SourceMap(map);
    const lines = text.split("\n");
    const start = group.strict ? 1 : 0;
    let at = start;
    group.files.forEach((file, index) => {
      const source = path.relative(from, path.join(root, file.path)).split(path.sep).join("/");
      assert.strictEqual(map.sources[index], source);
      assert.strictEqual(map.sourcesContent[index], file.text);
      const own = file.text.slice(0, -1).split("\n");
      own.forEach((line, row) => {
        assert.strictEqual(lines[at + row], line);
        for (const word of line.matchAll(/\S+/g)) {
          const entry = lookup.findEntry(at + row, word.index);
          assert.deepStrictEqual(
            [entry.originalSource, entry.originalLine, entry.originalColumn],
            [source, row, word.index],
            `${file.path}:${row + 1}:${word.index + 1}`,
          );
          checked += 1;
        }
      });
      assert.strictEqual(lines[at + own.length], ";");
      at += own.length + 1;
    });
  }
  assert.ok(checked > 10000, `${checked}`);

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "bundle-ui-"));
  try {
    // A whole run writes the bundles and their maps, naming files from the repository root,
    // and lists the bundles in order. The stand-in doesn't minify, so its first load isn't
    // held to the budget here.
    const out = path.join(tmp, "ui-bundle");
    const made = await ui.bundle({ root, out, esbuild: fakeEsbuild(), budget: Infinity });
    const names = groups.map((_, index) => `bundle-${index + 1}.js`);
    assert.deepStrictEqual(made.bundles.map((bundle) => bundle.name), names);
    assert.strictEqual(fs.readFileSync(path.join(out, "scripts.txt"), "utf8"),
      names.map((name) => `${name}\n`).join(""));
    groups.forEach((group, index) => {
      const map = JSON.parse(fs.readFileSync(path.join(out, `${names[index]}.map`), "utf8"));
      assert.deepStrictEqual(map.sources, group.files.map((file) => file.path));
      const script = fs.readFileSync(path.join(out, names[index]), "utf8");
      assert.ok(script.endsWith(`//# sourceMappingURL=${names[index]}.map\n`));
    });
    assert.strictEqual(fs.existsSync(`${out}-work`), false);

    // A first load is measured on the bundles and every other file the page loads (app.css),
    // each brotli-compressed as src/ui/compress.rs sends it, which unpacks to the same file.
    const others = ui.otherFiles(html);
    assert.deepStrictEqual(others, ["app.css"]);
    assert.deepStrictEqual(made.firstLoad.map((file) => file.name), [...names, ...others]);
    for (const file of made.firstLoad) {
      const body = fs.readFileSync(names.includes(file.name)
        ? path.join(out, file.name) : path.join(root, "ui", file.name));
      assert.strictEqual(file.size, body.length, file.name);
      assert.ok(file.sent < body.length, `${file.name}: ${file.sent} of ${body.length}`);
    }
    const loadSize = made.firstLoad.reduce((sum, file) => sum + file.size, 0);
    const loadSent = made.firstLoad.reduce((sum, file) => sum + file.sent, 0);
    assert.ok(loadSent * 10 <= loadSize * 3, `${loadSent} of ${loadSize}`);
    const small = Buffer.alloc(ui.MIN_COMPRESS_BYTES - 1, "a");
    assert.strictEqual(ui.sentBytes(small), small.length);
    const rust = (file, name) => {
      const text = fs.readFileSync(path.join(root, "src", "ui", file), "utf8");
      const value = new RegExp(`const ${name}: \\w+ = ([\\d_]+);`).exec(text);
      assert.ok(value, `${file} has ${name}`);
      return Number(value[1].replaceAll("_", ""));
    };
    assert.strictEqual(ui.MIN_COMPRESS_BYTES, rust("compress.rs", "MIN_COMPRESS_BYTES"));
    assert.strictEqual(ui.STATIC_BROTLI, rust("compress.rs", "STATIC_BROTLI"));
    assert.strictEqual(ui.BROTLI_WINDOW, rust("compress.rs", "BROTLI_WINDOW"));
    assert.strictEqual(ui.FIRST_LOAD_BUDGET, rust("page_load.rs", "FIRST_LOAD_TARGET"));

    // A first load over the budget fails the run, naming what each file sends; one at it passes.
    const sent = loadSent;
    await ui.bundle({ root, out, esbuild: fakeEsbuild(), budget: sent });
    await assert.rejects(
      ui.bundle({ root, out, esbuild: fakeEsbuild(), budget: sent - 1 }),
      new RegExp(`sends ${sent} bytes of static files, brotli-compressed, over the ${sent - 1} `
        + `bytes #3183 allows: bundle-1\\.js \\d+, .*app\\.css \\d+$`),
    );
    // An esbuild that drops "use strict", or whose map lost the files, fails the run.
    await assert.rejects(
      ui.bundle({ root, out, esbuild: fakeEsbuild((text) => text.replaceAll('"use strict";', "")) }),
      /must run strict/,
    );
    await assert.rejects(
      ui.bundle({ root, out, esbuild: fakeEsbuild(undefined, () => ["bundle.js"]) }),
      /must map back to/,
    );
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  console.log(`ok: ${scripts.length} scripts in ${groups.length} bundles, ${checked} mappings`);
}

main().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
