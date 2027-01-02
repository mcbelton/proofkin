// Keeps tests/ui.rs split by area (#4944): it fails when tests/ui.rs or a Rust file under
// tests/ui/ grows over the limits below. If one does, move its tests to the file of their area,
// or split the area by subject: don't raise the limit.
//
// Run by scripts/page-tests.mjs, and in CI by a test in tests/evidence.rs rather than tests/ui.rs,
// whose list of tests stays as it was.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

/// tests/ui.rs had 856 lines after the split: `ceiling` leaves room for the lines that include
/// about ten more areas. A file has fewer lines than `entry` and `area`, and tests/ui.rs at most
/// `ceiling`.
const LIMITS = { entry: 2000, ceiling: 900, area: 6000 };

/// The lines of a file, the last one too when nothing ends it. A CRLF ends one line, as LF does.
function lines(file) {
  const bytes = fs.readFileSync(file);
  let count = 0;
  for (const byte of bytes) if (byte === 10) count += 1;
  return bytes.length && bytes[bytes.length - 1] !== 10 ? count + 1 : count;
}

/// Every Rust file under `dir`, also in its folders.
function rustFiles(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const file = path.join(dir, entry.name);
    if (entry.isDirectory()) return rustFiles(file);
    return entry.name.endsWith(".rs") ? [file] : [];
  }).sort();
}

/// Each file of the UI tests under `root` with its lines and the most it may have.
function measure(root, limits = LIMITS) {
  const sized = (file, most) => ({ file: path.relative(root, file).split(path.sep).join("/"), lines: lines(file), most });
  return [
    sized(path.join(root, "tests", "ui.rs"), Math.min(limits.entry - 1, limits.ceiling)),
    ...rustFiles(path.join(root, "tests", "ui")).map((file) => sized(file, limits.area - 1)),
  ];
}

const tooLong = (files) => files.filter((f) => f.lines > f.most)
  .map((f) => `${f.file} has ${f.lines} lines: at most ${f.most} are allowed`);

// ---------- the limits, on files of a temporary folder ----------
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "ui-size-"));
try {
  const write = (name, text) => {
    const file = path.join(scratch, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
    return file;
  };
  const check = (limits) => tooLong(measure(scratch, limits));

  for (const [text, count] of [["", 0], ["a", 1], ["a\n", 1], ["a\nb", 2], ["a\r\nb\r\n", 2], ["a\r\nb", 2], ["\n\n", 2]]) {
    assert.equal(lines(write("counted.txt", text)), count, `the lines of ${JSON.stringify(text)}`);
  }

  write("tests/ui.rs", "x\n".repeat(LIMITS.ceiling));
  write("tests/ui/area.rs", "x\n".repeat(5999));
  assert.deepEqual(check(), [], "files at their limits pass");

  write("tests/ui/area.rs", `${"x\r\n".repeat(5999)}x`);
  assert.deepEqual(check(), ["tests/ui/area.rs has 6000 lines: at most 5999 are allowed"],
    "a last line that nothing ends counts");
  write("tests/ui/area.rs", "x\n");

  write("tests/ui/new/deeper/later.rs", "x\n".repeat(6000));
  write("tests/ui/new/notes.md", "x\n".repeat(6000));
  assert.deepEqual(check(), ["tests/ui/new/deeper/later.rs has 6000 lines: at most 5999 are allowed"],
    "a new area file is found in a folder too, and only Rust files count");
  write("tests/ui/new/deeper/later.rs", "x\n");

  write("tests/ui.rs", "x\n".repeat(LIMITS.ceiling + 1));
  assert.deepEqual(check(), [`tests/ui.rs has ${LIMITS.ceiling + 1} lines: at most ${LIMITS.ceiling} are allowed`]);

  const loose = { ...LIMITS, ceiling: 5000 };
  write("tests/ui.rs", "x\n".repeat(1999));
  assert.deepEqual(check(loose), [], "1,999 lines are under 2,000");
  write("tests/ui.rs", "x\n".repeat(2000));
  assert.deepEqual(check(loose), ["tests/ui.rs has 2000 lines: at most 1999 are allowed"],
    "a higher ceiling doesn't lift the 2,000");
} finally {
  fs.rmSync(scratch, { recursive: true, force: true });
}

// ---------- the UI tests as they are ----------
const files = measure(path.join(__dirname, ".."));
const [entry, ...areas] = files;
assert.ok(areas.length, "tests/ui/ has Rust files");
const over = tooLong(files);
assert.equal(over.length, 0, `move tests to the file of their area under tests/ui/, or split the area:\n${over.join("\n")}`);
const longest = areas.reduce((a, b) => (b.lines > a.lines ? b : a));
console.log(`${entry.file}: ${entry.lines} lines, at most ${entry.most}; ${areas.length} files under tests/ui/, `
  + `the longest ${longest.file}: ${longest.lines} lines, at most ${longest.most}`);
