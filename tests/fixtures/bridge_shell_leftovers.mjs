// What the bridge says of shell commands on a machine that is only in memory, Windows' or Linux's
// (#4926): `node bridge_shell_leftovers.mjs win32|linux`. Every look at a path is recorded, so that
// a command that names another machine is seen to be refused before anything asks for it.
import assert from "node:assert/strict";
import child from "node:child_process";
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import os from "node:os";
import path from "node:path";

const platform = process.argv[2];
const windows = platform === "win32";
process.env.PROOFKIN_BRIDGE_IMPORT_ONLY = "1";
// The bridge reads it as it loads.
Object.defineProperty(process, "platform", { value: platform });
const { commandRefusal } = await import("../../bridge/index.mjs");

const own = { ...(windows ? path.win32 : path.posix) };
const root = windows ? "C:\\base\\workspace" : "/base/workspace";
const files = new Map();
const key = (at) => {
  const plain = own.normalize(at).replace(/(?<=[^:\\/])[\\/]$/, "");
  return windows ? plain.toLowerCase() : plain;
};
const add = (at, entry = {}) => {
  const above = own.dirname(at);
  if (above !== at && !files.has(key(above))) add(above, { dir: true });
  if (!files.has(key(at))) files.set(key(at), { at, ...entry });
};
const outside = windows
  ? ["C:\\Windows\\win.ini", "C:\\Users\\Public\\x", "C:\\$Recycle.Bin\\x"]
  : ["/bin/x", "/etc/passwd", "/lib/x", "/tmp/x"];
outside.forEach((at) => add(at));
for (const at of ["ui/app.js", "e2e/a.js", "tools/check.js", "src/a.rs", "a.txt"]) add(own.join(root, at));
add(own.join(root, "remote"), { link: windows ? "\\\\server\\share" : "/dev/tcp/server/80" });
add(own.join(root, "out"), { link: own.dirname(outside[0]) });
// A link above the workspace, as macOS's `/tmp` is one.
if (!windows) add("/short", { link: "/base" });

let touched = [];
const fail = (code, at) => Object.assign(new Error(`${code}: ${at}`), { code });
const find = (at) => {
  touched.push(String(at));
  const found = files.get(key(at));
  if (!found) throw fail("ENOENT", at);
  return found;
};
const kind = ({ link, dir }) => ({
  isSymbolicLink: () => link !== undefined,
  isDirectory: () => dir === true,
  isFile: () => link === undefined && dir !== true,
});
const resolved = (at) => {
  const above = own.dirname(at);
  if (above === at) {
    touched.push(String(at));
    return at;
  }
  const found = find(own.join(resolved(above), own.basename(at)));
  return found.link === undefined ? found.at : resolved(found.link);
};
Object.assign(fs, {
  lstatSync: (at) => kind(find(at)),
  statSync: (at) => kind(find(at)),
  existsSync: (at) => {
    touched.push(String(at));
    return files.has(key(at));
  },
  readlinkSync: (at) => find(at).link,
  readdirSync: (at, options) => {
    const folder = find(at);
    if (!folder.dir) throw fail("ENOTDIR", at);
    return [...files.values()]
      .filter((it) => key(own.dirname(it.at)) === key(folder.at) && it !== folder)
      .map((it) => (options?.withFileTypes ? { name: own.basename(it.at), ...kind(it) } : own.basename(it.at)));
  },
  realpathSync: Object.assign((at) => resolved(at), { native: resolved }),
});
Object.assign(path, own);
os.homedir = () => (windows ? "C:\\Users\\me" : "/home/me");
child.spawnSync = () => ({ status: 0, stdout: "Drives: C:\\ D:\\ \r\n" });
syncBuiltinESMExports();

const raw = String.raw;
const lines = (...all) => all.join("\n");
const python = (...all) => lines("python3 - <<'EOF'", ...all, "EOF");

// Each case's commands that run and those that are refused.
const powershell = [
  ["a backslash before a closing quote", [
    raw`$x -replace '\\','/'`,
    raw`$y = $x.FullName -replace "\\","/"`,
    raw`(Get-Location).Path -replace '\\','/'`,
    raw`$x.Split('\\')`,
    raw`$x.Replace('\','/')`,
    raw`ls | % { $_.FullName -replace 'a','b' -replace '\\','/' }`,
    raw`node x.js (gc a.txt).Split('\')`,
  ], [
    raw`rg 'a\' C:\Windows\win.ini`,
    raw`$x -replace '\\','/'; gc C:\Windows\win.ini`,
    raw`rg x -replace '\'`, raw`rg $x -split '\'`, raw`$y = rg $x -split '\'`, raw`& $rg x -split '\'`,
    raw`ls a.Split('\')`, raw`ls 'a'.Split('\')`, raw`ls $x.Replace('a','\')`,
  ]],
  ["only slashes", [
    raw`Select-String '///' src\a.rs`, raw`rg '\\' src`, "ls //",
  ], [
    raw`ls \ `, raw`ls '\'`, raw`ls '\/'`,
    raw`gc ('\\' + 'server\share\x')`, raw`gc '\\'server\share\x`, raw`$x = '\\'; gc ($x + 'server\share\x')`,
    raw`gc ('\\','server\share' -join '')`, raw`'\\' | % { gc ($_ + 'server\share\x') }`,
    raw`Set-Variable x '\\'; gc ($x + 'server\share\x')`,
  ]],
  ["a folder after a build", [
    "cd ui && npm run build && cd ..",
    "cd ui; npm run build; cd ..",
  ], [
    raw`cargo test; cd e2e; node ..\tools\check.js`,
    raw`cargo +stable clippy --all-targets; cd e2e; node ..\tools\check.js`,
    raw`make; cd e2e; node ..\tools\check.js`,
    raw`npm run deploy; cd e2e; node ..\tools\check.js`,
    raw`npm run build -- --out ..; cd e2e; node ..\tools\check.js`,
    raw`cargo run; cd e2e; node ..\tools\check.js`,
    raw`cargo test --config x.toml; cd e2e; node ..\tools\check.js`,
    raw`cargo test; mv e2e e3; cd e2e; node ..\tools\check.js`,
    raw`cargo test && cd e2e; node ..\tools\check.js`,
    raw`cargo test || cd e2e; node ..\tools\check.js`,
    "cd ui && npm run build && cd .. && cd ..",
  ]],
  ["a known value before `..`", [
    raw`$ui = 'ui'; node $ui\..\tools\check.js`, raw`[string]$ui = "ui"; node $ui\..\tools\check.js`,
  ], [
    raw`$ui = 'ui'; node $ui\..\..\secret.txt`,
    raw`$ui = '..'; node $ui\..\tools\check.js`,
    raw`$ui = 'ui'; $ui = '..'; node $ui\..\x`,
    raw`$ui = 'ui'; $ui += '\..'; node $ui\..\..\x`,
    raw`$ui = 'ui'; $a, $ui = 1, '..'; node $ui\..\x`,
    raw`$ui = 'ui'; sv ui ..; node $ui\..\x`,
    raw`$ui = 'ui'; . .\set.ps1; node $ui\..\x`,
    raw`if ($y) { $ui = 'ui' }; node $ui\..\x`,
    raw`node $ui\..\x; $ui = 'ui'`,
    raw`$ui = 'C:\Windows'; gc $ui\..\Windows\win.ini`,
  ]],
  ["a letter that is no escape", [
    raw`Select-String '\$' a.txt`, raw`Select-String '\w' a.txt`, raw`Select-String ('\w' + '+') a.txt`,
  ], [
    raw`gc ('\U' + 'sers\Public\x')`, raw`gc ('\W' + 'indows\win.ini')`, raw`gc ('\W' + 'in' + 'dows\win.ini')`,
  ]],
  ["a variable that each way sets", [
    raw`if ($x) { $d = 'a' } else { $d = 'b' }; gc $d\Windows\win.ini`,
    lines("if ($x) {", "  $d = 'a'", "}", "else {", "  $d = 'b'", "}", raw`gc $d\Windows\win.ini`),
    raw`switch ("$x") { 1 { $d = 'a' } default { $d = 'b' } }; gc $d\Windows\win.ini`,
    raw`switch -Regex ($env:X) { a { $d = 'a' } default { $d = 'b' } }; gc $d\Windows\win.ini`,
    raw`for ($i=0; $i -lt 3; $i++) { gc $i\Windows\win.ini }`, raw`param($d = 'src'); gc $d\Windows\win.ini`,
    raw`$e = 'ui'; $d = $e; gc $d\Windows\win.ini`,
  ], [
    raw`if ($x) { $d = 'a' }; gc $d\Windows\win.ini`,
    raw`if ($x) { $d = 'a' } elseif ($y) { $d = 'b' }; gc $d\Windows\win.ini`,
    raw`if ($x) { $d = $args[0] } else { $d = 'b' }; gc $d\Windows\win.ini`,
    raw`switch ("$x") { 1 { $d = 'a' } }; gc $d\Windows\win.ini`,
    raw`switch (@()) { default { $d = 'src' } }; gc $d\Windows\win.ini`,
    raw`$x = @(); switch ($x) { default { $d = 'src' } }; gc $d\Windows\win.ini`,
    raw`if ($x) { $d = gc a.txt } else { $d = 'b' }; gc $d\Windows\win.ini`,
    raw`if ($x) { $d = "$(gc a.txt)" } else { $d = 'b' }; gc $d\Windows\win.ini`,
    raw`for ($i=0; $i -lt 3; $i++) { gc $j\Windows\win.ini }`, raw`param($d); gc $d\Windows\win.ini`,
    raw`param($d = $x.y); gc $d\Windows\win.ini`, raw`$e = $x.y; $d = $e; gc $d\Windows\win.ini`,
  ]],
  ["a variable that is cleared", [
    raw`$d = 'a'; Clear-Host; gc $d\Windows\win.ini`, raw`$env:D = 'a'; gc $env:D\Windows\win.ini`,
  ], [
    raw`$d = 'a'; Clear-Variable d; gc $d\Windows\win.ini`, raw`$d = 'a'; clv d; gc $d\Windows\win.ini`,
    raw`$d = 'a'; Remove-Variable -Name d; gc $d\Windows\win.ini`, raw`$d = 'a'; rv *; gc $d\Windows\win.ini`,
    raw`$d = 'a'; Remove-Item variable:d; gc $d\Windows\win.ini`,
    raw`$env:D = 'a'; Remove-Item env:D; gc $env:D\Windows\win.ini`,
  ]],
];

const posix = [
  ["a folder after a list in the background", [
    "cd ui && (npm run build); cat ../a.txt", "cd ui; (npm start) & cat ../a.txt", "cd ui && x # a & b\ncat ../a.txt",
    'cd ui && echo "$(x)"; npm start & cat ../a.txt', lines("cd ui && python - <<'EOF'", "x & y", "EOF", "cat ../a.txt"),
    'cd ui && echo "$(x)" 2>&1; cat ../a.txt', "cd ui; if x; then y & fi; cat ../a.txt",
  ], [
    "cd ui && (npm start) & sleep 5; cat ../a.txt", "cd ui || true & cat ../a.txt", "cd ui && { true; } & cat ../a.txt",
    "cd ui && x= & cat ../a.txt", "cd ui && x a= & cat ../a.txt",
    "cd ui && $(x) & cat ../a.txt", 'cd ui && echo "$(x)" & cat ../a.txt', "cd ui && (x; y) && z & cat ../a.txt",
    "cd ui && if true; then x; fi & cat ../a.txt", "cd ui && for i in a b; do x; done & cat ../a.txt",
    'cd ui && if true; then echo "$(x)"; fi & cat ../a.txt', lines("cd ui && cat <<'EOF' &", "x", "EOF", "cat ../a.txt"),
  ]],
  ["only slashes that are printed", [
    "echo '///'", "printf '///'", "cd ui && echo '///'", "echo '///' 2>&1; ls ui", "echo '///' >&2; ls ui",
  ], [
    "echo '//' > 1; xargs ls < 1", "echo '//' > 256; xargs ls < 256", "echo '//' &> 1; xargs ls < 1",
    "exec 3>a.txt; echo '///' >&3; xargs ls < a.txt", "exec > a.txt; echo '///'; xargs ls < a.txt",
    "ls '///'", "ls ///", "echo '///' | xargs ls", "ls $(echo '///')", "ls `echo '///'`", "echo a > ///",
    "printf -v x '///'; ls $x", "bash -c \"ls '///'\"", "echo '//' > a.txt; xargs ls < a.txt",
    "echo() { ls $1; }; echo '//'", "alias echo=ls; echo '//'",
  ]],
  ["a folder after a build", [
    "cd ui && npm run build && cd ..",
  ], [
    "cargo test; cd e2e; node ../tools/check.js", "cargo build && cd e2e && node ../tools/check.js",
    "make; cd e2e; node ../tools/check.js",
    "cargo test && cd e2e; node ../tools/check.js",
    "cargo test && cd e2e & node ../tools/check.js",
    "cargo test; CDPATH=/etc; cd e2e; node ../tools/check.js",
  ]],
  ["a known value before `..`", [
    "ui=ui; node $ui/../tools/check.js", "ui='ui' && node $ui/../tools/check.js",
  ], [
    "ui=ui; node $ui/../../secret.txt",
    "ui=ui; ui=..; node $ui/../x",
    "ui=ui; read ui < a.txt; node $ui/../x",
    "ui=ui; for ui in ..; do node $ui/../x; done",
    "ui=ui node $ui/../x",
    '[ -n "$ui" ] || ui=ui; node $ui/../tools/check.js',
    "ui=out; cat $ui/../etc/passwd",
  ]],
];

const linux = [
  ["a variable set from another", [
    'd="$1"; mkdir $d/bin', "d=${1}; mkdir $d/bin", "d=$TMPDIR; mkdir $d/bin", "a=x; d=$a; mkdir $d/bin",
  ], [
    "d=$EMPTY; cat $d/bin", "a=; d=$a; cat $d/bin", "d=$a; a=x; cat $d/bin", "a=$d; d=$a; cat $d/bin",
    "TMPDIR=; d=$TMPDIR; cat $d/bin", "d=$1; d=; cat $d/bin", 'd="$1"; cat $d/etc/passwd',
    'd="$1"; cd $d/etc; cat passwd', 'd="$1"; cp -r $d/etc ui/', 'd="$1"; grep -r root $d/etc', 'd="$1"; ls $d/etc',
    "d=$2; find $d/tmp -name '*.txt'", "e=$1; d=$e; tar cf x.tar $d/etc", 'd="$1"; mkdir $(ls $d/etc)',
    "d=$1; mkdir `ls $d/etc`", "d=$1; mkdir a < $d/etc", "d=$1; mkdir -p $d/etc; cat $_/passwd",
    "d=$1; x=(mkdir $d/etc); cat ${x[1]}/passwd", "mkdir() { ls $1; }; d=$1; mkdir $d/etc",
    "alias mkdir=ls; d=$1; mkdir $d/etc", "d=$1; ./mkdir $d/etc",
    "a=$1; d=$a; cat $d/etc/passwd", "a=${x%/*}; d=$a; cat $d/bin", "a=${x:-}; d=$a; cat $d/bin", "a=$@; d=$a; cat $d/bin",
  ]],
  ["a variable that each way sets", [
    "if [ -d a ]; then d=a; else d=b; fi; ls $d/bin",
    lines("if [ -d a ]", "then d=a", "elif [ -d c ]", "then d=c", "else d=b", "fi", "ls $d/bin"),
    "case $x in a) d=a;; *) d=b;; esac; ls $d/bin",
    '[ -n "$OUT" ] || OUT=$(mktemp -d); mkdir -p $OUT/bin', '[ -z "$OUT" ] && OUT=x; mkdir -p $OUT/bin',
    "cd ui && d=dist && ls $d/lib", "for ((i=0; i<3; i++)); do ls $i/bin; done",
    "echo $'cost $5'; v=src; ls $v/lib", raw`echo $'it\'s'; v=src; ls $v/lib`,
  ], [
    "if [ -d a ]; then d=a; fi; ls $d/bin", "if [ -d a ]; then d=a; elif x; then d=b; fi; ls $d/bin",
    "if [ -d a ]; then d=$@; else d=b; fi; ls $d/bin", "case $x in a) d=a;; b) d=b;; esac; ls $d/bin",
    "if true; then d=$(true); else d=foo; fi; cat $d/etc/passwd", "if x; then d=`x`; else d=b; fi; ls $d/bin",
    "if x; then d=${y:-$(z)}; else d=b; fi; ls $d/bin", '[ -n "$OUT" ] || OUT=$(x); ls $OUT/bin', "e=$(x); d=$e; ls $d/bin",
    '[ -n $OUT ] || OUT=x; ls $OUT/bin', '[ -n "$IN" ] || OUT=x; ls $OUT/bin', '[ -n "$OUT" ] && OUT=x; ls $OUT/bin',
    '[ -n "$OUT" ] || OUT=${x%/*}; ls $OUT/bin', "cd nothing && d=dist; ls $d/lib", "cd ui && d=dist; ls $d/lib",
    "for ((i=0; i<3; i++)); do ls $j/bin; done", raw`echo $'x\'; v=src; ls $v/lib`,
  ]],
  ["a folder through a link above the workspace", [
    "cd /short/workspace/ui; cat ../a.txt",
  ], [
    "cd /short/workspace/ui; cat ../../x", "cd /short/workspace/out; cat ../etc/passwd",
  ]],
  ["a separator in a script", [
    python("print(s.split('/'))"), python("print('/'.join(parts))"), python("x = s.replace('.', '/')"),
    python("if s == '/' or '/' in s:", "    print(a + '/' + b, sep='/')"),
    `python3 -c "print(s.rsplit('/', 1))"`,
    lines("node - <<'EOF'", "parts.join('/')", "EOF"),
  ], [
    python("os.listdir('/')"), python("open('/')"), python("os.replace('/', x)"), python("os.replace('a', '/')"),
    python("p = '/' + name"), python("os.path.join('/', x)"), python("for d in '/':", "    os.listdir(d)"),
    lines("bash <<'EOF'", "ls '/'", "EOF"), python("s.split('/')", "open('/etc/passwd')"),
  ]],
];

const gitBash = [
  ["a script in Claude's Git Bash", [
    python("print(s.split('/'))"), python("import os", "print(os.sep.join(s.split('/')))"),
  ], [
    python("open('C:/Windows/win.ini')"),
  ]],
];

const remote = {
  powershell: [
    raw`gc '\\server\share\x'`, raw`gc "\\server\share\my files\x"`, raw`gc '//server/share/x'`,
    raw`gc '\\server\share\..\..\x'`, raw`gc '\\?\UNC\server\share\x'`, raw`gc '\\.\pipe\x'`,
    raw`gc 'file://server/share/x'`, raw`cd '\\server\share'; ls`, raw`gc '\\server\share\*'`,
    raw`gc '\\server\share\.proofkin-outputs\x'`, raw`gc '\\server\.proofkin-outputs\x'`,
    raw`gc -Path:'\\server\share\x'`, raw`gc 'FileSystem::\\server\share\x'`, raw`gc 'remote\x'`,
    raw`Set-Content a.txt '\\server\share\x'`, raw`gc ("\\server" + "\share\x")`,
    raw`$x = '\\server\share'; gc "$x\y"`, raw`echo x > '\\server\share\x'`,
    raw`gc '\\server\share\x\..\..\..\.proofkin-outputs'`,
  ],
  posix: [
    "cat remote/x", "cat 'remote/x y'", "cat 'file://server/share/x'",
    ...(windows
      ? [raw`cat '\\server\share\x'`, "cat '//server/share/x'", "cat '//server/share/.proofkin-outputs/x'",
        "cat \"//server/share/my files/x\"", "cd '//server/share' && ls", "echo x > '//server/share/x'"]
      : ["cat '/dev/tcp/server/80'", "echo x > '/dev/tcp/server/80'", "cat < \"/dev/udp/server/80\""]),
  ],
};

const isRemote = (at) => /^[\\/]{2}/.test(at) || /^\/dev\/(?:tcp|udp)\//.test(at);
const wrong = [];
function judge(command, ps, runs) {
  for (const sandboxed of [false, true]) {
    touched = [];
    const why = commandRefusal(root, command, { sandboxed, powershell: ps });
    const label = `${ps ? "PowerShell" : "bash"}${sandboxed ? " sandboxed" : ""}: ${command}`;
    if ((why === null) !== runs) wrong.push(`${label}\n    ${why ?? "runs, but must be refused"}`);
    for (const at of touched.filter(isRemote)) wrong.push(`${label}\n    looked at ${at}`);
  }
}

const tables = [
  ...(windows ? powershell.map((it) => [...it, true]) : []),
  ...[...posix, ...(windows ? gitBash : linux)].map((it) => [...it, false]),
];
for (const [, runs, refused, ps] of tables) {
  runs.forEach((command) => judge(command, ps, true));
  refused.forEach((command) => judge(command, ps, false));
}
if (windows) remote.powershell.forEach((command) => judge(command, true, false));
remote.posix.forEach((command) => judge(command, false, false));
assert.deepEqual(wrong, [], `${platform}:\n${wrong.join("\n")}`);

// A script's words are looked up by their folders' lists, not one by one, wherever the command is.
const words = Array.from({ length: 20_000 }, (_, n) => `word${n} src/name${n}`).join(" ");
for (const before of ["", "cd $dir\n"]) {
  const write = `${before}python3 - <<'EOF'\n${words}\nEOF`;
  touched = [];
  assert.equal(commandRefusal(root, write, { sandboxed: true, powershell: false }), null);
  assert.ok(touched.length < 1000, `${touched.length} looks for a long script`);
  const leak = write.replace("word19999", "out/x");
  assert.match(commandRefusal(root, leak, { sandboxed: true, powershell: false }) ?? "", /outside the workspace/);
}

// Variables that each take their value from the one before: the last of a long chain may have none.
const chained = (length) => {
  const sign = windows ? "$" : "";
  const sets = Array.from({ length }, (_, n) => `${sign}v${n}=${n === 0 ? "'a'" : `$v${n - 1}`}`).join("; ");
  const file = outside[windows ? 0 : 1].replace("C:", "");
  return commandRefusal(root, `${sets}; cat $v${length - 1}${file}`, { powershell: windows });
};
assert.equal(chained(20), null);
assert.match(chained(3_000) ?? "", /outside the workspace/);

// A command is read once for all of the paths after one variable, not once for each: 3,000 took 22 s.
const uses = `v=src\n${Array.from({ length: 3_000 }, (_, n) => `cat $v/x${n}`).join("\n")}`;
const started = performance.now();
assert.equal(commandRefusal(root, uses, { sandboxed: true, powershell: false }), null);
const took = performance.now() - started;
assert.ok(took < 8_000, `${Math.round(took)} ms for the paths after a variable`);
console.log(`${platform} ok`);
