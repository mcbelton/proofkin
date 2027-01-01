// Where the words of a shell command lead: a port of src/llm/policy/shell_places.rs, function by
// function, so that Claude's commands are judged as Copilot's are (#4822). Change the two together;
// the tables in tests/fixtures/shell_commands_*.json check both. A word is refused for its place only
// when something is there outside the workspace: a file or folder by its path, or the folder it would
// be in, unless that is the drive's root. Best effort: the sandbox is what keeps a command in its
// workspace. What the Rust check knows and this can't, it refuses: whether another drive is on this
// machine, and where the folders of Git Bash's own root are.
import { spawnSync } from "node:child_process";
import { lstatSync, readdirSync, readlinkSync, statSync } from "node:fs";
import { basename, dirname, join, parse, sep } from "node:path";
import { PROFILES_DIR, REPOSITORY_DIR, TEMP_DIR, inProfile, namesFrom, real, sensitive, within } from "./paths.mjs";
import {
  bareChanges, displacing, likelyRegexes, plainCommands, quotedArguments, quotedPaths, rangeOperator, CURLY_QUOTES,
} from "./shell_patterns.mjs";
import { commandWords, leadsIntoProfiles, namesProfiles, wildcardMatches } from "./shell_words.mjs";
import { CHANGERS, inTemp, keepsFolders, prints } from "./shell_writes.mjs";

const WINDOWS = process.platform === "win32";

// What changes a script's folder, or may make a changer something else, wherever a word has it.
const HIDDEN_CHANGERS = ["chdir", "currentdirectory", "cdpath"];
// The programs and commands that run text they are given as commands.
const SHELLS = [
  "cmd", "powershell", "pwsh", "bash", "sh", "zsh", "dash", "ash", "ksh", "fish", "csh", "tcsh", "wsl",
  "iex", "invoke-expression", "eval",
];
// The programs that hand a shell the text after `-c` or `--call`, and only then.
const CALLERS = ["npx", "npm"];
// What a word that hands text to a shell holds in PowerShell.
const SHELL_NAMES = ["comspec", "scriptblock", "invokescript"];
// The commands that make a drive, whose letter then leads where the command says.
const DRIVE_MAKERS = ["new-psdrive", "ndr", "subst", "mountvol"];
// The commands that change a POSIX shell's folder.
const POSIX_CHANGERS = ["cd", "pushd", "popd"];
// What a POSIX shell's compound commands start with: a changer after one may not run.
const COMPOUNDS = [
  "do", "then", "else", "elif", "for", "while", "until", "if", "case", "select", "function", "trap",
];
// Names Windows gives its devices in every folder, some with a digit after them (`com1`).
const DEVICES = ["con", "prn", "aux", "nul"];
const PORTS = ["com", "lpt"];
// Where a command's output goes to no file.
const NO_FILES = ["/dev/null", "/dev/stdout", "/dev/stderr", "nul"];
// The folders of Git Bash's root, which it keeps in Git's folder and elsewhere (`/tmp`, `/proc`).
const GIT_BASH_ROOT = [
  "bin", "cmd", "cygdrive", "dev", "etc", "home", "lib", "mingw32", "mingw64", "clangarm64", "mnt",
  "opt", "proc", "root", "sbin", "tmp", "ucrt64", "usr", "var",
];
// How many names a wildcard may be compared with, links a path may follow, and folders a command may
// name, before the check can't tell where it leads.
const MOST_NAMES = 20_000;
const MOST_LINKS = 40;
const MOST_FOLDERS = 64;
// How many of the words that a list in braces makes are read.
const MOST_LISTS = 256;
// How many places one command may have looked up: a script's words may each count from many folders.
const MOST_LOOKUPS = 10_000;
const TOO_MANY = "this command names too many places for Proofkin to look each one up: write a long "
  + "text with your file tools, or split the command";

// What uses a path in PowerShell's own process, whose folder `cd` doesn't change: a type's method
// (`[IO.File]::ReadAllText`, `$file::Exists`) or a new object. The name of a plain type is in the
// first group.
const DOTNET = /(?:\[([\w.]+)\]|\]|\$\w+)\s*::|\bnew-object\b/gi;
// A type in brackets, its name in the first group: a cast to one may open a path
// (`[IO.StreamReader]'x'`), or make a value whose methods do (`([xml]'<a/>').Load('x')`).
const TYPE = /\[([A-Za-z][\w.]*)[[\],]/g;
// The types of .NET that take no path.
const NO_PATHS = [
  "console", "text.encoding", "environment", "math", "string", "int", "int32", "int64", "long", "byte",
  "double", "decimal", "float", "single", "bool", "switch", "char", "convert", "datetime", "timespan",
  "version", "guid", "regex", "array", "hashtable", "ordered", "object", "psobject", "pscustomobject",
  "void",
];

// A variable or a command of its own in a name, as PowerShell and a POSIX shell write one.
const VARIABLE = /\$[\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}?$^@*#!{(-]/u;
const TEMP_IN_BRACES = /\$\{((?:env:)?(?:tmpdir|temp|tmp))\}([/\\"'\s;]|$)/gi;
// A command that gives one of the temp folder's variables another value.
const TEMP_SET = /\b(?:tmpdir|temp|tmp)\}?\s*[-+*/%?]*=|(?:^|[^$])\benv:[\\/]?(?:temp|tmp)\b|setenvironmentvariable|\b(?:unset|read)\b[^;\n]*\b(?:tmpdir|temp|tmp)\b/i;

/** `text` with `${env:TEMP}` and the like written without their braces, which would end the word. */
export const withoutTempBraces = (text) => text.replace(TEMP_IN_BRACES, "$$$1$2");

/** Why no one can tell what is at a path: it is on another machine, or the lookup failed (`error`). */
class Doubt extends Error {
  constructor(error = null) {
    super(error ?? "another machine");
    this.error = error;
  }
}

const isSlash = (c) => c === "/" || (WINDOWS && c === "\\");
const SLASH = WINDOWS ? /[/\\]/ : /\//;
const onlySlashes = (word) => (WINDOWS ? /^[/\\]*$/ : /^\/*$/).test(word);
const withoutSlashes = (word) => word.replace(WINDOWS ? /^[/\\]+|[/\\]+$/g : /^\/+|\/+$/g, "");
const wild = (name) => /[*?]/.test(name) || (name.includes("[") && name.includes("]"));

/**
 * If `word` is a URL, whether it is a file's (`file`), the path that one names, its `%2e` and the like
 * read, and whether it is on another machine (`machine`): `file://server/x`, not `file://localhost/x`
 * nor `file:/x`.
 */
function url(word) {
  const [, rest] = /^file:(\/[^]*)$/i.exec(word) ?? [];
  if (rest === undefined) return /^[A-Za-z0-9+\-.]{2,}:\/\//.test(word) ? { file: false } : null;
  const read = (path) => {
    const text = path.replace(/(?:%[0-9A-Fa-f]{2})+/g, (hex) => Buffer.from(hex.replaceAll("%", ""), "hex").toString());
    return WINDOWS && /^[/\\][A-Za-z]:/.test(text) ? text.slice(1) : text;
  };
  if (!rest.startsWith("//")) return { file: true, path: read(rest), machine: false };
  const after = rest.slice(2);
  const end = after.search(SLASH);
  const host = end === -1 ? after : after.slice(0, end);
  if (host === "" || host.toLowerCase() === "localhost") {
    return { file: true, path: read(after.slice(host.length)), machine: false };
  }
  // What the shell makes a path of, and a path written without its first slash.
  if (/^[$%.]/.test(host) || (WINDOWS && /^[A-Za-z]:$/.test(host))) {
    return { file: true, path: host.startsWith("%") ? after : read(after), machine: false };
  }
  return { file: true, path: read(rest), machine: true };
}

/**
 * How a shell reads `word` as a path: `kind` and the text of its names (`rest`). "drive" is from the
 * root of the drive `drive`, "drive-folder" from that drive's own current folder (`C:x`), "root" from
 * the root of the drive the command is on, "here" from the command's folder, and "network" on another
 * machine, or a device. In Git Bash (`gitBash`) `/c/x` is on the drive `c`, a path in its own root is
 * "elsewhere", and any other from there is "nowhere".
 */
function start(word, gitBash = false) {
  if (!WINDOWS) {
    // Bash's own names for a connection to another machine.
    const machine = /^\/dev\/(?:tcp|udp)\/([^]*)$/.exec(word);
    if (machine) return { kind: "network", rest: machine[1] };
    return { kind: word.startsWith("/") ? "root" : "here", rest: word };
  }
  if (/^[A-Za-z]:/.test(word)) {
    const rest = word.slice(2);
    return { kind: isSlash(rest[0]) ? "drive" : "drive-folder", drive: word[0].toUpperCase(), rest };
  }
  const rest = word.replace(/^[/\\]+/, "");
  const slashes = word.length - rest.length;
  if (slashes > 1 && namesShare(rest)) return { kind: "network", rest };
  // `///`, `//!`, or a regex's `\\target\\`.
  if (gitBash && word.startsWith("/")) return inGitBash(word);
  return { kind: slashes === 0 ? "here" : "root", rest: word };
}

/**
 * Whether `rest`, what follows the slashes that a word of Windows starts with, has another machine's
 * name and that of a share on it, or leads to a device (`\\?\`).
 */
const namesShare = (rest) => /^(?:[?.][/\\]|[^/\\]+[/\\]+[^/\\])/.test(rest);

/** Where Git Bash reads `word`, from its root, to lead (see `start`). */
function inGitBash(word) {
  if (leavesItsFolder(word)) return { kind: "root", rest: word };
  const [first, ...rest] = namesOf([], word);
  if (first === undefined) return { kind: "elsewhere", rest: word };
  const name = first.toLowerCase();
  if (/^[a-z]$/.test(name)) return { kind: "drive", drive: name.toUpperCase(), rest: `/${rest.join("/")}` };
  const known = wild(name) ? GIT_BASH_ROOT.some((it) => wildcardMatches(name, it)) : GIT_BASH_ROOT.includes(name);
  return { kind: known ? "elsewhere" : "nowhere", rest: word };
}

/**
 * The names of `path` from `from`, with `.` and `..` taken out: the folder above a root is the root.
 * A name is as Windows reads it: without a stream (`x:y`) or dots at its end.
 */
function namesOf(from, path) {
  const names = [...from];
  for (const each of path.split(SLASH)) {
    if (each === "" || each === ".") continue;
    if (each === "..") {
      names.pop();
      continue;
    }
    const name = WINDOWS ? each.split(":")[0].replace(/[. ]+$/, "") : each;
    if (name !== "") names.push(name);
  }
  return names;
}

/** Whether no file can have the name `name`, so that nothing is there without a look. */
function noName(name) {
  if (Buffer.byteLength(name) > 255 || name.includes("\0")) return true;
  if (!WINDOWS) return false;
  if (/[<>"|*?:\u0000-\u001f\u007f]/.test(name)) return true;
  const stem = name.split(".")[0].toLowerCase();
  const port = stem.replace(/[0-9]+$/, "");
  return DEVICES.includes(stem) || (PORTS.includes(port) && stem.length === port.length + 1);
}

/** Whether the names of `path` lead out of the folder it counts from. */
function leavesItsFolder(path) {
  let depth = 0;
  for (const name of path.split(SLASH)) {
    if (name === "..") depth -= 1;
    else if (name !== "" && name !== ".") depth += 1;
    if (depth < 0) return true;
  }
  return false;
}

/** The root of `path`'s drive, or of the share it is on. */
const rootOf = (path) => parse(path).root;
/** The names of the absolute path `path`, from its root. */
const namesIn = (path) => path.slice(rootOf(path).length).split(sep).filter(Boolean);
const joined = (root, names) => join(root, ...names);
const nothing = (error) => ["ENOENT", "ENOTDIR", "ENAMETOOLONG"].includes(error.code);

/** What `look` finds, `none` if nothing is there; doubts where the lookup fails. */
function looked(look, none) {
  try {
    return look();
  } catch (error) {
    if (nothing(error)) return none;
    throw new Doubt(error.code ?? error.message);
  }
}

/**
 * What is at `name` in the folder `dir`, a link not followed: null if nothing is. The folder's list
 * says it of one that can't be opened, such as Windows' own at the drive's root.
 */
function seen(dir, name) {
  try {
    return lstatSync(join(dir, name));
  } catch (error) {
    if (nothing(error)) return null;
    const listed = looked(() => readdirSync(dir, { withFileTypes: true }), [])
      .find((entry) => entry.name.toLowerCase() === name.toLowerCase());
    if (listed) return listed;
    throw new Doubt(error.code ?? error.message);
  }
}

/** The names in the folder `dir`: none if it is no folder. */
const entries = (dir) => looked(() => readdirSync(dir), []);

/**
 * What is known of the places a command names: where each leads, its path with links resolved, the
 * places that names with wildcards lead to and the names in each folder; and how many were looked up.
 */
const newLookups = () => (
  { count: 0, walks: new Map(), resolved: new Map(), matches: new Map(), lists: new Map(), below: new Map() });

/** The letters of this machine's drives, in capitals, or null if Windows doesn't say. */
function drives() {
  const fsutil = join(process.env.SystemRoot || "C:\\Windows", "System32", "fsutil.exe");
  // Lists them without a look at any: one may be on another machine.
  const listed = spawnSync(fsutil, ["fsinfo", "drives"], { encoding: "latin1", windowsHide: true, timeout: 10_000 });
  const letters = [...(listed.stdout ?? "").matchAll(/([A-Z]):\\/g)].map((m) => m[1]);
  return listed.status === 0 && letters.length > 0 ? letters : null;
}

/**
 * The words that a POSIX shell may make of `word`, as far as MOST_LISTS of them: one for each name of
 * a list (`.{.,x}/y`), with the text a variable may get (`${x:-..}/y`), the folder above for
 * `${PWD%/*}`, and the characters that `$'\x2e'` names.
 */
function made(word) {
  const character = (_, hex, octal) => String.fromCharCode(hex ? parseInt(hex, 16) : parseInt(octal, 8));
  const named = word.includes("$'")
    ? word.replace(/\\(?:[xuU]0*([2-7][0-9A-Fa-f])|(0?[4-7][0-7]|1[0-7]{2}))/g, character).replaceAll("$'", "")
    : word;
  const bare = named.replace(/['"]/g, "").replaceAll("${PWD%/*}", "..");
  const left = [bare.replace(/\$\{[A-Za-z0-9_]+:?[-=+]([^{}]*)\}/g, "$1")];
  const words = [];
  for (let lists = 0; lists < MOST_LISTS && left.length > 0; lists += 1) {
    const next = left.pop();
    const list = /\{[^{}]*,[^{}]*\}/.exec(next);
    if (!list) {
      words.push(next);
      continue;
    }
    const [before, after] = [next.slice(0, list.index), next.slice(list.index + list[0].length)];
    const names = list[0].slice(1, -1).split(",").slice(0, MOST_LISTS - left.length);
    left.push(...names.map((name) => before + name + after));
  }
  return words;
}

/**
 * Whether the `/` or `//` at `span` in `text`, code in a string or a script, divides two values rather
 * than names the root: `print(10 / 3)`, `x = total / n`. Not in a command of its own (`ls / x`).
 */
function divides(text, { start, end }) {
  if (!/^\/\/?$/.test(text.slice(start, end)) || !/^[ \t]+[\w($]/.test(text.slice(end))) return false;
  const line = text.slice(text.lastIndexOf("\n", start) + 1, start);
  return /(?:[)\]]|(?:^|[^\w.$/\\-])[0-9][\w.]*|\breturn[ \t]+[\w$.]+|(?:[=,+*[]|-[ \t]|[\w=+*/,(][ \t]*\()[ \t]*[A-Za-z_$][\w$.]*)[ \t]+$/
    .test(line);
}

/**
 * Whether the shell command `text` may give the variable `name` (`x`, `env:x`) no value: it unsets it,
 * or sets it to an empty text or another variable's (`x=`, `$x = $y`).
 */
function emptied(text, name, ps) {
  const flags = ps ? "gi" : "g";
  // What names the working folder's variable beside a `read` rarely sets it: `read x < $PWD/y`.
  const unsets = name === "PWD" ? "unset(?:[ \\t]+-?\\w+)*[ \\t]+" : "(?:unset|read)\\b[^;\\n]*\\b";
  if (new RegExp(`\\b${unsets}${name}\\b`, flags).test(text)) return true;
  const sets = new RegExp(ps ? `\\$${name}[ \\t]*=[ \\t]*([^\\s;|&]*)` : `(?:^|[^\\w$])${name}=([^\\s;|&]*)`, flags);
  const values = [...text.matchAll(sets)].map((m) => m[1]);
  return values.some((value) => (
    value.replace(/['"]/g, "").replace(/\$(?:PWD\b|\{PWD\})/g, "/").replace(/\$[\w:]+|\$\{\w+\}/g, "") === ""));
}

/**
 * Where what a shell reads as one piece, opened at `at` in `text`, ends: past the quote or the
 * parenthesis or brace that closes it, also where it holds others (`"$(x "y")"`).
 */
function past(text, at, ps) {
  const open = [];
  for (let i = at; i < text.length; i += 1) {
    const c = text[i];
    const inside = open.at(-1);
    if (inside !== undefined && c === inside.at(-1)) {
      open.pop();
      if (open.length === 0) return i + 1;
    } else if (inside === "'") {
      continue;
    } else if (c === (ps ? "`" : "\\")) {
      i += 1;
    } else if (inside === '"') {
      if (c === "(" && text[i - 1] === "$") open.push(")");
      else if (c === "`") open.push("`");
    } else if (inside !== "$'") {
      // A POSIX shell reads escapes in `$'...'`.
      if (c === "'") open.push(!ps && text[i - 1] === "$" ? "$'" : "'");
      else if (c === '"' || c === "`") open.push(c);
      else if (c === "(") open.push(")");
      else if (c === "{") open.push("}");
    }
  }
  return text.length;
}

// What closes each of a POSIX shell's compound commands.
const CLOSERS = { if: "fi", while: "done", until: "done", for: "done", select: "done", case: "esac" };
// The commands that set the variables they are given.
const DECLARERS = ["export", "local", "declare", "readonly", "typeset"];
// A block's list of commands so far: whether one that surely ran sets the variable (`ran`), or one
// that did if the next one runs (`chained`), and whether what comes may be skipped, also after a
// command that ran (`either`).
const NEW_LIST = { ran: false, chained: false, skipped: false, either: false };
// A statement so far: whether it has begun, has only assignments (`plain`), is one of DECLARERS, sets
// the variable, takes a pipe or has a redirection's target next, and the kind of word it is in.
const NEW_STATEMENT = {
  begun: false, plain: true, declares: false, sets: false, piped: false, target: false, word: null,
};

/**
 * Whether the shell command `text` surely gives the variable `name` a value before `at`, and in the same
 * shell: by an assignment that nothing skips and no block holds that ends before `at` (`x=build; `,
 * `a && x=build && `), or as the variable of the loop that `at` is in. False where this may read `text`
 * otherwise than its shell. `bodies`: its here-strings and here-documents; `runsText`: whether a shell
 * may run its quoted text, where it then knows only what is set there.
 */
function assigned(text, name, ps, at, bodies, runsText) {
  if (ps && (CURLY_QUOTES.test(text.slice(0, at)) || text.slice(0, at).includes("--%"))) return false;
  const block = (closer, set, from) => (
    { closer, from, entry: set, sure: set, loops: false, ...NEW_LIST, ...NEW_STATEMENT });
  const blocks = [block(null, false, 0)];
  let here = blocks[0];
  let i = 0;
  // Whether the lines after this one are a here-document's.
  let awaits = false;
  const set = () => here.sure || here.ran || here.chained
    // `x=build y=$x/z`, but not `x=build cat $x/z`.
    || (here.sets && here.plain && !here.declares && here.word === "value");
  const push = (closer, loops = false) => {
    here = block(closer, set() || loops, i);
    blocks.push(here);
  };
  const pop = () => {
    blocks.pop();
    here = blocks.at(-1);
  };
  const branch = () => Object.assign(here, { sure: here.entry }, NEW_LIST, NEW_STATEMENT);
  const restart = (from) => {
    blocks.splice(0, blocks.length, block(null, false, from));
    [here] = blocks;
    i = from;
  };
  const endWord = () => {
    if (here.word === "sets") here.sets = true;
    here.word = null;
  };
  const openWord = () => {
    here.begun = true;
    if (ps || here.word !== null) return;
    here.word = here.target ? "target" : "word";
    if (!here.target && !here.declares) here.plain = false;
    here.target = false;
  };
  const end = (separator) => {
    endWord();
    if (here.sets && here.plain && !here.piped && separator !== "|") {
      if (!here.skipped) here.ran = true;
      else if (!here.either) here.chained = true;
    }
    Object.assign(here, NEW_STATEMENT, { piped: separator === "|" });
    i += separator.length;
    here.from = i;
    if (separator === "&&" || separator === "||") {
      here.skipped = true;
      if (separator === "||") [here.either, here.chained] = [true, false];
    } else if (separator !== "|") {
      // A list that `&` ends ran in a shell of its own.
      here.sure ||= here.ran && separator !== "&";
      Object.assign(here, NEW_LIST);
    }
  };
  const sets = new RegExp(`^\\$${name}[ \\t]*=(?!=)`, "i");
  const loops = new RegExp(`^\\(\\s*\\$${name}\\s+in\\b`, "i");
  // Long enough for what these, and the words below, look for.
  const ahead = () => text.slice(i, i + name.length + 200);

  while (i < at) {
    const c = text[i];
    const next = text[i + 1];
    const last = text[i - 1];
    if (c === "\n") {
      const body = awaits ? bodies.find(({ start }) => start === i + 1) : null;
      if (body === undefined) return false;
      if (here.begun) end("\n");
      else here.from = i += 1;
      awaits = false;
      if (!body) continue;
      if (at >= body.end) i = body.end;
      else if (runsText && body.literal) restart(body.start);
      else return set();
    } else if (/\s/.test(c)) {
      endWord();
      i += 1;
    } else if (c === "#" && (last === undefined || /[\s;|&(){}]/.test(last))) {
      const line = text.indexOf("\n", i);
      if (line === -1 || line >= at) return set();
      i = line;
    } else if (ps && c === "<" && next === "#") {
      const close = text.indexOf("#>", i);
      if (close === -1) return false;
      i = close + 2;
      if (!here.begun) here.from = i;
    } else if (ps && c === "@" && /^@['"][ \t]*\r?\n/.test(ahead())) {
      const start = text.indexOf("\n", i) + 1;
      const body = bodies.find((it) => it.start === start);
      if (!body) return false;
      openWord();
      if (at >= body.end) i = body.end + 2;
      else if (runsText && body.literal) restart(start);
      else return set();
    } else if (c === "'" || c === '"' || (!ps && c === "`") || (c === "$" && next === "{")) {
      const close = past(text, c === "$" ? i + 1 : i, ps);
      if (at < close) {
        if (c !== "'" || !runsText) return set();
        restart(i + 1);
        continue;
      }
      openWord();
      i = close;
    } else if (c === (ps ? "`" : "\\")) {
      if (next !== "\n" && next !== "\r") openWord();
      i += 2;
    } else if (c === ";") {
      end(";");
      // The end of one of a `case`'s branches.
      if (!ps && next === ";") branch();
    } else if (c === "&" && next === "&") {
      end("&&");
    } else if (c === "&") {
      const redirects = last === "<" || last === ">" || last === "|" || next === ">";
      if (redirects) i += 1;
      else end("&");
    } else if (c === "|" && next === "|") {
      end("||");
    } else if (c === "|") {
      if (ps || last === ">") i += 1;
      else end("|");
    } else if (c === "(") {
      here.loops ||= ps && loops.test(ahead()) && /\bforeach\s*$/i.test(text.slice(here.from, i));
      openWord();
      i += 1;
      push(")");
    } else if (c === ")") {
      i += 1;
      if (here.closer === ")") pop();
      else if (here.closer === "esac") branch();
      else return false;
    } else if (c === "{" && (ps || ((here.word === null || last === ")") && /\s/.test(next ?? " ")))) {
      openWord();
      endWord();
      const inLoop = here.loops;
      here.loops = false;
      i += 1;
      push("}", inLoop);
    } else if (c === "}" && (ps || (here.closer === "}" && !here.begun))) {
      if (here.closer !== "}") return false;
      i += 1;
      pop();
    } else if (c === "<" || c === ">") {
      endWord();
      here.target = true;
      if (!ps && text.startsWith("<<<", i)) i += 3;
      else if (!ps && c === "<" && next === "<") [awaits, i] = [true, i + 2];
      else i += 1;
    } else if (ps) {
      // First in its statement, but for a type and other variables it sets: `[string]$x = `.
      here.sets ||= c === "$" && sets.test(ahead())
        && /^(?:\s|\[[\w.[\]]+\]|\$[\w:]+\s*=)*$/.test(text.slice(here.from, i));
      here.begun = true;
      i += 1;
    } else if (here.word !== null || here.target) {
      openWord();
      i += 1;
    } else {
      const [word] = /^[^\s;|&()<>]*/.exec(ahead());
      const assignment = /^([A-Za-z_]\w*)(?:\[[^\]]*\])?\+?=/.exec(word);
      const closer = Object.hasOwn(CLOSERS, word) ? CLOSERS[word] : null;
      if (here.begun || !/^(?:[a-z]+|!)$/.test(word)) {
        if (here.plain && assignment) {
          here.begun = true;
          here.word = assignment[0] === `${name}=` ? "sets" : "value";
          i += assignment[0].length;
        } else if (/^[0-9]+$/.test(word) && /[<>]/.test(text[i + word.length] ?? "")) {
          i += word.length;
        } else {
          openWord();
          i += 1;
        }
      } else if (closer) {
        openWord();
        endWord();
        const loop = closer === "done" ? /^(?:for|select)[ \t]+(\w+)\s+in\b/.exec(ahead()) : null;
        i += loop ? loop[0].length : word.length;
        push(closer);
        here.loops = loop?.[1] === name;
        // Its words name no command.
        here.begun = word === "for" || word === "select" || word === "case";
        here.plain = !here.begun;
      } else if (Object.values(CLOSERS).includes(word)) {
        if (here.closer !== word) return false;
        i += word.length;
        pop();
      } else {
        i += word.length;
        if (word === "else" || word === "elif") branch();
        else if (word === "do") here.sure ||= here.loops;
        else if (DECLARERS.includes(word)) here.begun = here.declares = true;
        else if (!["then", "time", "!"].includes(word)) [here.begun, here.plain, here.word] = [true, false, "word"];
      }
    }
  }
  return set();
}

/** The words of `text` as a shell may name a command: letters, digits, `-`, `_` and `$`. */
const named = (text) => [...text.matchAll(/[A-Za-z0-9\-_$]+/g)];
/** `text` in lowercase, as a shell reads its names: without the escapes it drops from one. */
const unescaped = (text) => text.toLowerCase().replace(/[`^]/g, "");

/**
 * Whether the PowerShell command `text` may use a path from the folder of its process (DOTNET, TYPE). A
 * bracket in one of `quoted`, text that no shell runs, or right after a value, whose index it holds, is
 * no type's.
 */
function usesDotnet(text, quoted) {
  const takesPath = (name) => !NO_PATHS.includes(name.toLowerCase().replace(/^system\./, ""));
  // PowerShell runs what `"$([xml]$x)"` holds.
  const runs = ({ start: from, end }) => text[from - 1] === '"' && text.slice(from, end).includes("$(");
  const isType = (at) => !/[\p{Alphabetic}\p{N}_)$.]$/u.test(text.slice(Math.max(0, at - 2), at))
    && !quoted.some((it) => it.start <= at && at < it.end && !runs(it));
  return [...text.matchAll(DOTNET)].some(([, name]) => name === undefined || takesPath(name))
    || [...text.matchAll(TYPE)].some(({ 1: name, index }) => takesPath(name) && isType(index));
}

/**
 * Whether `text`, in lowercase and without its escapes, hands a shell text to run by the option of one
 * of CALLERS: `npx -yc "..."`, `npm exec --call "..."`.
 */
function callsShell(text) {
  return text.split(/[;\n|&]/).some((command) => {
    const words = named(command).map((m) => m[0]);
    const at = words.findIndex((word) => CALLERS.includes(word));
    return at !== -1 && words.slice(at + 1).some((word) => word.startsWith("--cal")
      || (word.length <= 4 && /^-(?!-).*c/.test(word)));
  });
}

/**
 * From where on in `text` a word is in a block, in parentheses or in what a statement assigns, so that
 * what it says may be used only later, and from where on it isn't. A shell may run what one of
 * `strings`, its quoted ones, holds: a word is in a block if it is with their braces or without.
 */
function heldFrom(text, strings) {
  const found = [{ at: 0, held: false }];
  // The braces and the parentheses still open: in all of the text, and outside its strings.
  const all = { braces: 0, parens: 0 };
  const outside = { braces: 0, parens: 0 };
  let assigned = false;
  let next = 0;
  for (const { 0: c, index } of text.matchAll(/[{}()=;\n]/g)) {
    while (next < strings.length && strings[next].end <= index) next += 1;
    const quoted = next < strings.length && strings[next].start <= index;
    if ("{}()".includes(c)) {
      const kind = "{}".includes(c) ? "braces" : "parens";
      for (const open of quoted ? [all] : [all, outside]) {
        // One that closes nothing opens no debt: `echo '}'`.
        open[kind] = "{(".includes(c) ? open[kind] + 1 : Math.max(0, open[kind] - 1);
      }
    } else {
      assigned = c === "=";
    }
    const held = assigned || [all, outside].some(({ braces, parens }) => braces > 0 || parens > 0);
    if (found.at(-1).held !== held) found.push({ at: index + 1, held });
  }
  return found;
}

/** The last of `list`, in the order of `at`, that starts at or before `at`. */
function lastBefore(list, at) {
  let from = 0;
  let to = list.length;
  while (to - from > 1) {
    const middle = (from + to) >> 1;
    if (list[middle].at <= at) from = middle;
    else to = middle;
  }
  return from;
}

/**
 * Where `text`, a PowerShell command, surely has the inside of a quoted string. It stops at the first
 * it can't be sure of, as every quote after it may then open or close another string (as
 * quoted_strings in src/llm/policy.rs).
 */
function quotedStrings(text) {
  const found = [];
  if (CURLY_QUOTES.test(text) || ["<#", "--%", "${"].some((s) => text.includes(s))) return found;
  let open = null;
  let quote = null;
  for (let at = 0; at < text.length; at += 1) {
    const c = text[at];
    if (quote === null) {
      if (c === "`") break;
      if (c === "'" || c === '"') [open, quote] = [at + 1, c];
    } else if (c === quote) {
      found.push({ start: open, end: at });
      quote = null;
    } else if (c === "\n" || c === "\r" || (quote === '"' && (c === "`" || text.startsWith("$(", at)))) {
      break;
    }
  }
  return found;
}

/**
 * Where `text`, a shell command, has the lines of a here-string (`@'` … `'@`) or a here-document
 * (`<<EOF`), and whether the shell leaves each as it is (`literal`). Not one that a comment may open,
 * or that runs a command of its own (`$(...)`).
 */
function bodies(text) {
  const open = /@(['"])[ \t]*\r?\n|<<-?[ \t]*(['"]?)([\p{Alphabetic}\p{M}\p{Nd}\p{Pc}\p{Join_Control}]+)(['"]?)[^\n]*\n/gu;
  const found = [];
  for (let m = open.exec(text); m; m = open.exec(text)) {
    const quote = m[1] ?? m[2] ?? "";
    const word = m[3];
    const start = m.index + m[0].length;
    let end = null;
    for (let at = start; at < text.length;) {
      const next = text.indexOf("\n", at);
      const line = text.slice(at, next === -1 ? text.length : next);
      if (word === undefined ? line.startsWith(`${quote}@`) : line.trim() === word) {
        end = at;
        break;
      }
      at = next === -1 ? text.length : next + 1;
    }
    if (end === null) break;
    const body = text.slice(start, end);
    const runs = quote !== "'"
      && (body.includes("$(") || (word !== undefined && quote === "" && body.includes("`")));
    const line = text.lastIndexOf("\n", m.index - 1) + 1;
    const literal = quote === "'" || (word !== undefined && quote !== "");
    if (!runs && !(m.index > 0 && text.slice(line, m.index).includes("#"))) found.push({ start, end, literal });
    open.lastIndex = end;
  }
  return found;
}

/**
 * Where a shell command's words lead. A word is used as an "argument", which a command may take as a
 * path, or as "text" that no shell runs: in a script, or in a quoted string that holds more.
 */
export class Places {
  /**
   * `root`: the workspace, links resolved; `text`: the command; `ps`: whether the shell is
   * PowerShell; `folders`: Proofkin's profile folders.
   */
  constructor(root, text, ps, folders) {
    this.root = root;
    this.text = text;
    this.ps = ps;
    this.gitBash = WINDOWS && !ps;
    this.profiles = folders;
    this.bodies = bodies(text);
    let outside = "";
    let from = 0;
    for (const body of this.bodies) {
      outside += text.slice(from, body.start);
      from = body.end;
    }
    outside = unescaped(outside + text.slice(from));
    // `x.sh` is a script's name, `cmd.exe` a shell's.
    this.runsText = SHELL_NAMES.some((name) => outside.includes(name))
      || callsShell(outside)
      || named(outside).some(({ 0: word, index }) => (
        SHELLS.includes(word) && !(word.endsWith("sh") && outside[index - 1] === ".")));
    const names = named(this.runsText ? unescaped(text) : outside).map((m) => m[0]);
    this.strings = quotedStrings(text);
    // Where the shell puts nothing in the place of a variable. A POSIX shell's escaped quotes may
    // open and close other strings than these.
    const unsure = this.runsText || (!ps && /\\['"]/.test(text));
    this.literal = unsure ? [] : [
      ...this.strings.filter((it) => text[it.start - 1] === "'"),
      ...this.bodies.filter((it) => it.literal),
    ];
    this.regexes = likelyRegexes(text, ps);
    this.makesDrives = DRIVE_MAKERS.some((name) => names.includes(name))
      || names.includes("mount")
      || (names.includes("net") && names.includes("use"));
    this.setsTemp = TEMP_SET.test(text);
    this.dotnet = ps && usesDotnet(text, this.runsText ? [] : [...this.strings, ...this.bodies]);
    this.held = heldFrom(text, this.strings);
    this.lookups = newLookups();
    const changers = names.filter((name) => CHANGERS.includes(name)).length;
    const lower = text.toLowerCase();
    const hidden = HIDDEN_CHANGERS.some((name) => lower.includes(name) && !names.includes(name));
    // The folder the command is in from each of these places on, or null if no one can tell: then
    // it may be in any of `folders`.
    this.moves = this.follow();
    if (this.moves?.length !== changers + 1 || hidden) this.moves = null;
    this.folders = this.moves ? null : this.namedFolders();
  }

  /** The places of `text`, which a command only writes, for `writtenRefusal`. */
  static written(root, text, ps, folders) {
    const places = Object.create(Places.prototype);
    return Object.assign(places, {
      root, text, ps, gitBash: WINDOWS && !ps, profiles: folders,
      bodies: [{ start: 0, end: text.length }], literal: [{ start: 0, end: text.length }],
      strings: [], regexes: [], runsText: false, makesDrives: false, setsTemp: true,
      dotnet: false, held: [{ at: 0, held: false }], lookups: newLookups(),
      moves: [{ at: 0, folder: root }], folders: null,
    });
  }

  /**
   * Why the text of these places, which a command only writes, is refused, or null: for a word that
   * names a credential file or Proofkin's profiles, or a full path to something outside, on another
   * machine or a device. What else it says leads nowhere from the command.
   */
  writtenRefusal() {
    const words = commandWords(this.text).map(([at, word]) => [{ start: at, end: at + word.length }, word]);
    return first([...words, ...this.wholeWords()], ([span, word]) => this.writtenWord(span, word))
      ?? this.tooMany();
  }

  writtenWord(span, word) {
    if (NO_FILES.includes(word) || onlySlashes(word)) return null;
    if (namesProfiles(word)) {
      return `${word} may lead to Proofkin's profiles, which text that a command writes may not name`;
    }
    const link = url(word);
    if (link && !link.file) return null;
    const path = link ? link.path : word;
    const { kind, rest } = this.start(path);
    // Windows reads `/\` as `\\` too, but in a script it starts a regex (`/\n/g`).
    const machine = kind === "network" && (!WINDOWS || path.startsWith("\\\\") || path.startsWith("//"));
    const full = kind === "drive" || (kind === "root" && !WINDOWS)
      || (machine && this.namesMachine(span.start, rest))
      || (kind === "elsewhere" && namesOf([], rest).length > 1);
    if (full) return this.judge(span, path, "text", this.after(span.end));
    return sensitive(path.split(/[/\\]/).filter(Boolean)) ? `${word} may contain credentials` : null;
  }

  start(word) {
    return start(word, this.gitBash);
  }

  /**
   * Whether the command names the home folder in a way of its own: by a `cd` without a folder, also in
   * text it hands a POSIX shell, or by an account's name (`~root/x`). A word in one of `skipped` is
   * no path.
   */
  goesHome(skipped) {
    if (bareChanges(this.text, this.ps).some((at) => !this.inScript(at))) return true;
    if (this.ps) return false;
    const handed = () => quotedArguments(this.text, this.ps)
      .some(([, inner]) => /[;&|\n]/.test(inner) && bareChanges(inner, this.ps).length > 0);
    return (this.runsText && handed()) || commandWords(this.text).some(([at, word]) => (
      /^~[A-Za-z_][\w.-]*(?:\/|$)/.test(word)
      && !this.inScript(at)
      && (this.runsText || !/['"]/.test(this.text[at - 1] ?? ""))
      && !skipped.some((it) => it.start <= at && at < it.end)));
  }

  /** The character at `at`, or undefined past the end. */
  after(at) {
    const code = this.text.codePointAt(at);
    return code === undefined ? undefined : String.fromCodePoint(code);
  }

  /** Whether a look on the drive of `root` stays on this machine: null if there is no such drive. */
  local(root) {
    if (!WINDOWS) return true;
    const letter = root[0].toUpperCase();
    if (letter === this.root[0].toUpperCase() && this.root[1] === ":") return true;
    this.drives ??= drives() ?? "unknown";
    if (this.drives !== "unknown" && !this.drives.includes(letter)) return null;
    // It may be another machine's: Node can't tell without a look, which would contact it.
    return false;
  }

  /**
   * What `name` in the folder `dir` is, links followed one by one, so that one that leads to another
   * machine is seen before anything contacts it. Null if nothing is there.
   */
  step(dir, name, links) {
    if (noName(name)) return null;
    const path = join(dir, name);
    const meta = seen(dir, name);
    if (!meta) return null;
    if (!meta.isSymbolicLink()) return path;
    links.followed += 1;
    if (links.followed > MOST_LINKS) throw new Doubt("it has too many links");
    let target;
    try {
      target = readlinkSync(path);
    } catch (error) {
      throw new Doubt(error.code ?? error.message);
    }
    if (/^\\\\\?\\[A-Za-z]:/.test(target)) target = target.slice(4);
    const { kind, drive, rest } = start(target);
    if (kind === "network") throw new Doubt();
    if (kind === "here") return this.walk(dir, target, links);
    if (kind === "root") return this.walk(rootOf(dir), target, links);
    const root = `${drive}:\\`;
    const local = this.local(root);
    if (local === null) return null;
    if (!local) throw new Doubt();
    return this.walk(root, rest, links);
  }

  /** Where `path`, without wildcards, leads from the folder `from`, whose own links are followed. */
  walk(from, path, links) {
    let at = from;
    for (const name of path.split(SLASH)) {
      if (name === "" || name === ".") continue;
      if (name === "..") {
        at = dirname(at);
        continue;
      }
      at = this.step(at, name, links);
      if (at === null) return null;
    }
    return at;
  }

  /**
   * What the lookup `kind` has for `path`, or what `look` finds there, so that each place is looked up
   * once. Doubts past MOST_LOOKUPS of them, as `tooMany` then says.
   */
  once(kind, path, look) {
    const seen = this.lookups[kind];
    let found = seen.get(path);
    if (!found) {
      if (this.lookups.count >= MOST_LOOKUPS) {
        this.lookups.count = MOST_LOOKUPS + 1;
        throw new Doubt(TOO_MANY);
      }
      this.lookups.count += 1;
      try {
        found = { value: look() };
      } catch (error) {
        if (!(error instanceof Doubt)) throw error;
        found = { error };
      }
      seen.set(path, found);
    }
    if (found.error) throw found.error;
    return found.value;
  }

  /** Why the command is refused if it names more places than this looks up, or null. */
  tooMany() {
    return this.lookups.count > MOST_LOOKUPS ? TOO_MANY : null;
  }

  /** Where the full path `path` leads (`found`), and past how many links: from the workspace on in it. */
  walked(path) {
    return this.once("walks", path, () => {
      const links = { followed: 0 };
      const names = namesIn(path);
      const found = within(path, this.root)
        ? this.walk(this.root, names.slice(namesIn(this.root).length).join("/"), links)
        : this.walk(rootOf(path), names.join("/"), links);
      return { found, links: links.followed };
    });
  }

  /** The full path `path` once links are resolved: where nothing is there, its name in its folder's. */
  real(path) {
    const missing = () => {
      try {
        return this.walked(path).found === null;
      } catch (error) {
        if (error instanceof Doubt) return false;
        throw error;
      }
    };
    if (dirname(path) !== path && missing()) return join(this.real(dirname(path)), basename(path));
    return this.once("resolved", path, () => real(path));
  }

  /**
   * Every place that `names` lead to from `from`, their wildcards read as a shell reads them: each with
   * the last `name` it was found by, which a link may have beside its target's. A `..` is the folder
   * above the one that the names before it lead to, links followed.
   */
  matching(from, names) {
    const path = names.includes("..") ? `${from}/${names.join("/")}` : joined(from, names);
    return this.once("matches", path, () => this.matched(from, names));
  }

  matched(from, names) {
    let left = MOST_NAMES;
    let found = [{ place: from, name: basename(from) }];
    for (const name of names) {
      if (name === "..") {
        found = found.map(({ place }) => ({ place: dirname(place), name }));
        continue;
      }
      const next = [];
      const add = (dir, entry) => {
        const place = this.step(dir, entry, { followed: 0 });
        if (place !== null) next.push({ place, name: entry });
      };
      const pattern = name.toLowerCase();
      for (const { place: dir } of found) {
        add(dir, name);
        if (!wild(name)) continue;
        for (const entry of entries(dir)) {
          if (left === 0) throw new Doubt("its wildcard has too much to match");
          left -= 1;
          if (entry !== name && wildcardMatches(pattern, entry.toLowerCase())) add(dir, entry);
        }
      }
      found = next;
    }
    return found;
  }

  /**
   * Whether a `.proofkin` folder with profiles in it is anywhere below the places `names` lead to from
   * `from`, as a `**` after them may find it. No link is followed, and one of that name counts.
   */
  below(from, names) {
    return this.once("below", joined(from, names), () => {
      let left = MOST_NAMES;
      const folders = this.matched(from, names).map(({ place }) => place);
      while (folders.length > 0) {
        const folder = folders.pop();
        for (const entry of looked(() => readdirSync(folder, { withFileTypes: true }), [])) {
          if (left === 0) throw new Doubt("its wildcard has too much to match");
          left -= 1;
          const path = join(folder, entry.name);
          if (entry.name.toLowerCase() === REPOSITORY_DIR) {
            const profiles = () => entries(path).some((name) => name.toLowerCase() === PROFILES_DIR);
            if (entry.isSymbolicLink() || profiles()) return true;
          }
          if (entry.isDirectory()) folders.push(path);
        }
      }
      return false;
    });
  }

  /**
   * Whether something is where `names` lead from the root `root`: a file or folder, or the folder it
   * would be in, unless that is the root itself.
   */
  search(root, names) {
    if (names.length === 0) return true;
    return this.matching(root, names.length > 1 ? names.slice(0, -1) : names).length > 0;
  }

  /** Whether a name in `root` starts with `start`. */
  hasName(root, start) {
    const names = this.once("lists", root, () => entries(root).map((name) => name.toLowerCase()));
    return names.some((name) => name.startsWith(start.toLowerCase()));
  }

  /**
   * Whether a name in `root` starts with `name`, the only one of the word `path`, and may be what the
   * command makes of it: one that goes on with `next`, where the scan ended the word (`C:\Program` of
   * `C:\Program Files`), or any for an argument (`joinable`), which the shell may join to what comes
   * next (`'C:\Us' + 'ers'`, `p=/et; cat ${p}c`). Not an escape such as `\n`.
   */
  goesOn(root, name, path, joinable, next) {
    const escape = WINDOWS && isSlash(path[0]) && [...name].length === 1;
    if (joinable && !escape && !isSlash(path.at(-1)) && this.hasName(root, name)) return true;
    return next !== undefined && " (){},;=&'`".includes(next) && this.hasName(root, `${name}${next}`);
  }

  /**
   * The folder the command is in from the start and after each command that surely changes it, to a
   * folder that is there and in the workspace. Null if one goes where this can't tell: also into a
   * folder that a command before it may have put elsewhere or made a link (`mv ui u2; cd ui`), or if
   * the folder it went into may be moved or removed after that (`cd ui; mv ../ui ../../u2`). The
   * workspace's root stays.
   */
  follow() {
    const moves = [{ at: 0, folder: this.root }];
    const pushed = [];
    for (const { words, end, kept } of plainCommands(this.text, this.ps, keepsFolders)) {
      if (words.length === 0) return null;
      // A POSIX shell tells `CD` from `cd`, and has none of PowerShell's names for it.
      const name = this.ps ? words[0].toLowerCase() : words[0];
      const args = words.slice(1);
      if (COMPOUNDS.includes(name)) break;
      if (!(this.ps ? CHANGERS : POSIX_CHANGERS).includes(name)) continue;
      const here = moves.at(-1).folder;
      let folder;
      if (name === "popd" || name === "pop-location") {
        folder = args.length === 0 ? pushed.pop() : null;
      } else if (args.length === 1) {
        folder = this.folder(here, args[0]);
      } else if (this.ps && args.length === 2 && ["-path", "-literalpath"].includes(args[0].toLowerCase())) {
        folder = this.folder(here, args[1]);
      }
      if (!folder || (!kept && folder !== this.root)) return null;
      if (name === "pushd" || name === "push-location") pushed.push(here);
      moves.push({ at: end, folder });
    }
    const displaced = displacing(this.text, this.ps, this.runsText)
      .some((at) => moves[lastBefore(moves, at)].folder !== this.root && !this.inScript(at));
    return displaced ? null : moves;
  }

  /** The folder `word` names from `here`, if it is there, in the workspace and on no link's way. */
  folder(here, word) {
    // Not the temp folder either (see `expanded`).
    if (/^[-~@]/.test(word) || wild(word) || /[$%]/.test(word)) return null;
    const { kind, drive, rest } = this.start(word);
    let place;
    if (kind === "here") place = joined(rootOf(here), namesOf(namesIn(here), rest));
    else if (kind === "root") place = joined(rootOf(here), namesOf([], rest));
    else if (kind === "drive") place = joined(`${drive}:\\`, namesOf([], rest));
    else return null;
    if (kind === "drive" && !this.local(place)) return null;
    try {
      const { found, links } = this.walked(place);
      if (found === null || links > 0 || !statSync(found).isDirectory()) return null;
      return namesFrom(this.root, this.real(place)) ? place : null;
    } catch {
      return null;
    }
  }

  /** The workspace's root and every folder the command names, from there or from another one. */
  namedFolders() {
    const folders = [this.root];
    // How many of the folders each word was read from, as one may lead to more from a later one.
    const read = new Map();
    for (const [, word] of commandWords(this.text)) {
      const known = folders.length;
      for (let n = read.get(word) ?? 0; n < known; n += 1) {
        if (folders.length >= MOST_FOLDERS || this.tooMany()) return folders;
        const folder = this.folder(folders[n], word);
        if (folder && !folders.includes(folder)) folders.push(folder);
      }
      read.set(word, known);
    }
    return folders;
  }

  /** The folders the word at `at` may count from. */
  from(at, used) {
    if (!this.moves) return this.folders;
    if (this.moves.length === 1) return [this.root];
    const now = lastBefore(this.moves, at);
    const later = this.moves.slice(now).map(({ folder }) => folder);
    // What a block, a string or a variable holds may be used only later.
    const held = used === "text" || this.held[lastBefore(this.held, at)].held;
    const folders = held ? later : later.slice(0, 1);
    if (this.dotnet && !this.changesFolder(at) && !folders.includes(this.root)) folders.push(this.root);
    return folders;
  }

  /** Whether the word at `at` is one that a command changes the shell's folder to. */
  changesFolder(at) {
    const before = this.text.slice(0, at);
    const statement = /[^;\n&|]*$/.exec(before)[0];
    const name = named(statement)[0]?.[0];
    return !statement.includes("(") && name !== undefined && CHANGERS.includes(name.toLowerCase());
  }

  /** How the command uses what is at `span`. */
  used(span) {
    const holds = (it) => it.start <= span.start && span.end <= it.end;
    const longer = (it) => it.end - it.start > span.end - span.start;
    const text = !this.runsText
      && (this.bodies.some(holds) || this.strings.some((it) => holds(it) && longer(it)));
    return text ? "text" : "argument";
  }

  /** Whether `at` is in a here-string or here-document that no shell runs. */
  inScript(at) {
    return !this.runsText && this.bodies.some((body) => body.start <= at && at < body.end);
  }

  /**
   * `word` with a variable of the temp folder at its start replaced by the task's own. For Claude
   * that variable may lead to a temp folder its sandbox gives it instead: what is in either is the
   * task's, and `judge` refuses a `..` out of it, as no one can tell where that leads.
   */
  expanded(word) {
    const rest = this.setsTemp ? null : inTemp(word, this.ps);
    return rest === null ? word : join(this.root, TEMP_DIR) + rest;
  }

  /**
   * Whether the word at `at` is only the backslashes of an escape before a separator of the scan
   * (`a\|b`) or a script's (`'\\'`), not the drive's root.
   */
  onlyEscapes(at, word) {
    if (!/^\\[\\/]*$/.test(word)) return false;
    const end = at + word.length;
    if (this.inScript(at)) return true;
    if (!/[|(){}]/.test(this.text[end] ?? "")) return false;
    const before = this.text[at - 1] ?? "";
    const apart = /[\p{White_Space},;=]/u.test(before);
    // Past an escaped quote it goes on with that word.
    if (before === '"' && this.text[at - 2] === "\\" && !this.runsText) return true;
    return this.strings.some((it) => it.start <= at && end < it.end)
      && ((!this.runsText && !apart) || this.regexes.some((it) => it.start <= at && at < it.end));
  }

  /**
   * Whether the word at `at` goes on from a closing quote, brace or parenthesis, with which the scan
   * ended what comes before it: `"$dir"/x`, `${dir}/x`.
   */
  glued(at) {
    // A script's own quotes join nothing to it: Python's `r'...'`.
    if (at === 0 || this.inScript(at)) return false;
    const last = this.text[at - 1];
    const ahead = this.text[at - 2] ?? "";
    return ")}".includes(last)
      || (`'"\``.includes(last) && ahead !== "" && !/[\p{White_Space}([{,;=|&:@'"]/u.test(ahead));
  }

  /**
   * Whether the shell may put something in the place of a variable at `span`: not in single quotes,
   * nor past a POSIX shell's escape.
   */
  expands(span) {
    for (let at = this.text.indexOf("$", span.start); at !== -1 && at < span.end; at = this.text.indexOf("$", at + 1)) {
      let from = at;
      while (!this.ps && !this.runsText && this.text[from - 1] === "\\") from -= 1;
      if ((at - from) % 2 === 0 && !this.literal.some((it) => it.start <= at && at < it.end)) return true;
    }
    return false;
  }

  /**
   * `path`, at `span`, from the folder that a variable at its start may hold (`$PWD`), if a `..` leads
   * out of that folder.
   */
  led(span, path) {
    const holds = path.startsWith("$") ? this.expands(span) : WINDOWS && this.runsText && path.startsWith("%");
    const end = path.search(SLASH);
    const rest = path.slice(end);
    return holds && end !== -1 && leavesItsFolder(rest) ? rest.replace(WINDOWS ? /^[/\\]+/ : /^\/+/, "") : path;
  }

  /** Whether the variable `name` surely has a value at `span`: from the command, or the shell's own. */
  given(name, span) {
    if (this.ps && name.toLowerCase() === "pwd") return true;
    if (emptied(this.text, name, this.ps)) return false;
    // A path that the text doesn't have as it is may be anywhere in it.
    const at = span.end > span.start ? span.start : this.text.length;
    return name === "PWD" || assigned(this.text, name, this.ps, at, this.bodies, this.runsText);
  }

  /**
   * Whether something is where `path`, an argument at `span`, leads if the variables it starts with
   * have no value: `$x/etc/passwd` is then `/etc/passwd`. Not one that the command surely gives a
   * value before it.
   */
  unset(span, path) {
    const found = (this.ps ? /^((?:\$(?:env:)?\w+)+)([/\\][^]*)$/i : /^((?:\$\w+)+)([/\\][^]*)$/).exec(path);
    if (!found || !isSlash(found[2][0]) || onlySlashes(found[2]) || !this.expands(span)) return false;
    const names = found[1].split("$").slice(1);
    if (names.some((name) => this.given(name, span))) return false;
    try {
      return this.starts(span.start, "argument", found[2])?.some(({ root, names: from }) => (
        !within(joined(root, from), this.root) && this.search(root, from))) ?? true;
    } catch (error) {
      if (error instanceof Doubt) return true;
      throw error;
    }
  }

  /**
   * `names`, those of the word `path` at `span`, as far as the command says them: up to one that the
   * shell puts something in, which may be any name that starts as it does. That is a variable, one of
   * `cmd` (`%x%`), or a POSIX shell's braces (`/et{c,x}`). `next` comes after the word.
   */
  known(span, path, used, next, names) {
    const read = [...names];
    if (next === "{" || next === "(") {
      if (read.length > 0 && !isSlash(path.at(-1))) read[read.length - 1] += next;
      else read.push(next);
    }
    const signs = [];
    if (this.expands(span)) signs.push(VARIABLE);
    if (!this.ps && used === "argument") signs.push(/\{/);
    if (WINDOWS && this.runsText) signs.push(/%/);
    for (const [n, name] of read.entries()) {
      const found = signs.map((sign) => name.search(sign)).filter((at) => at !== -1);
      if (found.length > 0) return [...read.slice(0, n), `${name.slice(0, Math.min(...found))}*`];
    }
    return names;
  }

  /**
   * Which wildcards of the word at `at` count as `.proofkin` and as `profiles`: those that match one
   * that is there, or all of them where this can't tell which folder the word leads from.
   */
  wildcards(at, word) {
    const found = { proofkin: false, profiles: false };
    if (!/[*?[]/.test(word)) return found;
    const all = { proofkin: true, profiles: true };
    if (!this.moves || this.glued(at) || !/^[\x00-\x7f]*$/.test(word) || /[$%~]/.test(word)) return all;
    // A switch's value, or a file at a Git revision.
    const colon = word.indexOf(":");
    const onDrive = this.start(word).kind.startsWith("drive");
    const path = colon === -1 || onDrive ? word : word.slice(colon + 1);
    // A `**` finds folders at any depth where a POSIX shell's option says so, or in one that always
    // does, but none that starts with a dot unless a name after it does or another option says so.
    const deep = !this.ps
      && (/globstar|\b(?:zsh|ksh|fish)\b/i.test(this.text) || /[/\\]\.[^/\\]*[*?[]/.test(path));
    try {
      for (const { root, names } of this.startsOf(at, "text", path) ?? []) {
        for (let end = 1; end <= names.length; end += 1) {
          if (!wild(names[end - 1])) continue;
          if (deep && names[end - 1] === "**" && names.slice(end).some((name, i, rest) => (
            leadsIntoProfiles(rest.slice(i).join("/").toLowerCase(), true)))
            && this.below(root, names.slice(0, end - 1))) {
            return all;
          }
          for (const { place, name } of this.matching(root, names.slice(0, end))) {
            const either = [name.toLowerCase(), basename(place).toLowerCase()];
            found.proofkin ||= either.includes(REPOSITORY_DIR);
            found.profiles ||= either.includes(PROFILES_DIR);
          }
        }
      }
    } catch (error) {
      if (error instanceof Doubt) return all;
      throw error;
    }
    return found;
  }

  /**
   * The places that `path`, at `at` in the command, may lead to, each the root of its drive and its
   * names from there. Null if it is on another machine or where this can't tell, and none if its
   * drive isn't there.
   */
  starts(at, used, path) {
    try {
      return this.startsOf(at, used, path);
    } catch (error) {
      if (error instanceof Doubt) return null;
      throw error;
    }
  }

  /**
   * The places that `path` leads to from the folder `from`: with its `..` taken out by its text, as
   * Windows and a shell's `cd` do, and in a POSIX shell also as the system does for its commands, which
   * follows a link first (`link/../x`).
   */
  leads(from, path) {
    const byText = { root: rootOf(from), names: namesOf(namesIn(from), path) };
    const written = path.split(SLASH).flatMap((name) => (name === ".." ? name : namesOf([], name)));
    const last = written.lastIndexOf("..");
    if (this.ps || !written.slice(0, Math.max(last, 0)).some((name) => name !== "..")) return [byText];
    const rest = written.slice(last + 1);
    const text = joined(byText.root, byText.names);
    const found = this.matching(from, written.slice(0, last + 1))
      .map(({ place }) => ({ root: rootOf(place), names: [...namesIn(place), ...rest] }))
      .filter(({ root, names }) => joined(root, names) !== text);
    return [byText, ...found];
  }

  /** The same, but doubts where a lookup fails. */
  startsOf(at, used, path) {
    const { kind, drive, rest } = this.start(path);
    if (kind === "network" || kind === "elsewhere") return null;
    if (kind === "nowhere") return [];
    const here = this.from(at, used);
    const fromHere = () => here.flatMap((folder) => this.leads(folder, rest));
    if (kind === "here") return fromHere();
    if (kind === "root") {
      const found = [...new Set(here.map(rootOf))].flatMap((root) => this.leads(root, rest));
      // Nothing is above a root: it is the rest of a path (`"${dir}/../x"`).
      return leavesItsFolder(path) ? [...found, ...fromHere()] : found;
    }
    const root = `${drive}:\\`;
    const local = this.local(root);
    if (local === null && !this.makesDrives) return [];
    if (!local) return null;
    const found = this.leads(root, rest);
    if (kind === "drive-folder") {
      for (const folder of here) {
        if (rootOf(folder).toLowerCase() === root.toLowerCase()) {
          found.push({ root, names: namesOf(namesIn(folder), rest) });
        }
      }
      // In text `c:` is rarely a path (`fn f(c: char)`), and as one the folder it is in.
      if (used === "text" && rest === "" && found.length > 1) found.shift();
    }
    return found;
  }

  /**
   * Why the command is refused for where one of its words leads, or null. `spans` are its words and
   * where each starts; a word in one of `skipped` is no path.
   */
  refusal(spans, skipped) {
    const skips = (start, end) => skipped.some((s) => s.start < end && start < s.end);
    const words = spans.filter(([at, word]) => !skips(at, at + word.length));
    return first(words, ([at, word]) => this.word(at, word))
      ?? first(
        this.wholeWords().filter(([span]) => !skips(span.start, span.end)),
        ([span, word]) => this.judge(span, word, "text"),
      )
      ?? first(
        this.quotedPaths().filter(([span]) => !skips(span.start, span.end)),
        ([span, path]) => this.judge(span, path, "argument"),
      )
      ?? this.tooMany();
  }

  /**
   * The quoted arguments with a blank in them whose `..` leads out of the folder they count from:
   * `"../my files/x"`. The scan has only their words, in a string that holds more.
   */
  quotedPaths() {
    return quotedPaths(this.text, this.ps, prints)
      .filter(([span, path]) => ["here", "drive-folder"].includes(this.start(path).kind)
        && leavesItsFolder(path) && !this.inScript(span.start));
  }

  /** Why the word at `at` is refused for where it leads. */
  word(at, word) {
    const span = { start: at, end: at + word.length };
    if (
      NO_FILES.includes(word) || word.startsWith("-") || this.onlyEscapes(at, word)
      || (this.ps && rangeOperator(this.text, span, this.strings))
    ) {
      return null;
    }
    const used = this.used(span);
    const next = this.after(span.end);
    const link = url(word);
    // The sandbox keeps the network off, not files.
    if (link?.machine) return this.outside(word);
    if (link) return link.file ? this.judge(span, link.path, "argument", next) : null;
    if (onlySlashes(word) && (used === "argument" ? this.glued(at) : divides(this.text, span))) return null;
    if (WINDOWS && used === "argument") {
      // `cd..` and `cd\` need no space.
      const glued = /^(?:cd|chdir)(?=[\\/]|\.\.)/i.exec(word);
      if (glued && (this.ps || this.runsText)) return this.judge(span, word.slice(glued[0].length), used, next);
    }
    if (WINDOWS && word.startsWith("/")
      && !(this.gitBash ? this.inRoot(word, used) : this.noSwitch(at, word, used))) {
      return null;
    }
    // A POSIX shell's list of paths: `/a:/b`.
    const paths = !this.ps && word.startsWith("/") ? word.split(/:(?=\/)/) : [word];
    return first(paths, (path) => this.judge(span, path, used, next));
  }

  /**
   * Whether `word`, which starts with `/` in PowerShell, is a folder to change to, another
   * machine's or the rest of a path (`"${dir}/../x"`), not a switch (`/s`).
   */
  noSwitch(at, word, used) {
    if (used !== "argument") return false;
    if (this.start(word).kind === "network" || leavesItsFolder(word)) return true;
    let end = at;
    while (end > 0 && " \t'\"".includes(this.text[end - 1])) end -= 1;
    let from = end;
    while (from > 0 && /[A-Za-z0-9\-_$]/.test(this.text[from - 1])) from -= 1;
    return CHANGERS.includes(this.text.slice(from, end).toLowerCase()) && word.toLowerCase() !== "/d";
  }

  /**
   * Whether `word`, which starts with `/` in Git Bash, may be a path: not a switch of a Windows
   * program (`//c`), nor in text a word of one name (`/c/` in a script's regex).
   */
  inRoot(word, used) {
    if (/^\/\/[^/\\]*$/.test(word)) return word === "//" && used === "argument";
    return used === "argument" || namesOf([], word).length > 1;
  }

  /**
   * The words of the command that its quotes and escapes split or join, which `refusal` doesn't see
   * whole: `'C:\My Files\x'`, `"\W"indows`. Only those that may lead out of the folder they count
   * from.
   */
  wholeWords() {
    const { text } = this;
    const found = quotedArguments(text, this.ps);
    // An escaped blank goes on with its word: `` C:\Program` Files ``.
    const runs = this.ps
      ? /(?:`[^\r\n]|[^\p{White_Space};|&()<>,={}])+/gu
      : /(?:\\[^]|[^\p{White_Space};|&()<>,={}])+/gu;
    for (const m of text.matchAll(runs)) {
      const span = { start: m.index, end: m.index + m[0].length };
      const quoted = /['"`^]/.test(m[0]);
      const word = m[0].replace(/['"`^]/g, "");
      if (quoted) found.push([span, word]);
      // Outside quotes, or in text that a shell runs, a POSIX shell drops an escape (`/e\tc`) and the
      // line end after it.
      if (!this.ps && word.includes("\\") && (this.runsText || !quoted) && this.used(span) === "argument") {
        found.push([span, word.replace(/\\\n?/g, "")]);
      }
    }
    if (!this.ps) {
      for (const m of text.matchAll(/[^\p{White_Space};|&()<>]+/gu)) {
        const span = { start: m.index, end: m.index + m[0].length };
        if (/\{|\$'/.test(m[0]) && this.used(span) === "argument") {
          found.push(...made(m[0]).map((word) => [span, word]));
        }
      }
    }
    for (const quote of ["'", '"']) {
      let open = null;
      for (let at = 0; at < text.length; at += 1) {
        if (text[at] === "\n") {
          open = null;
        } else if (text[at] === quote) {
          if (open !== null) found.push([{ start: open, end: at }, text.slice(open, at)]);
          open = at + 1;
        }
      }
    }
    return found
      .map(([span, word]) => [span, word.trim()])
      .filter(([, word]) => (this.start(word).kind !== "here" || word.includes(".."))
        && !onlySlashes(word)
        && !word.includes("://")
        && !word.startsWith("-")
        && !(WINDOWS && word.startsWith("/") && !(this.gitBash && this.inRoot(word, "text"))));
  }

  /**
   * Why `word`, at `span` in the command, is refused for where it leads: something is there outside
   * the workspace, no one can tell, or an argument's `..` leads out. `next` is what comes after it in
   * the command, where a name with a space may go on.
   */
  judge(span, word, used, next) {
    const at = span.start;
    let path = this.expanded(word);
    if (path !== word && leavesItsFolder(inTemp(word, this.ps))) return this.outside(word);
    path = this.led(span, path);
    if (used === "argument" && this.unset(span, path)) return this.outside(word);
    let { kind, rest } = this.start(path);
    if (used === "text" && kind === "network" && !this.namesMachine(at, rest)) {
      path = path.slice(path.length - rest.length - 1);
      ({ kind, rest } = this.start(path));
    } else if (used === "text" && kind === "root" && WINDOWS) {
      path = path.replace(/^[/\\]+(?=[/\\])/, "");
      ({ kind, rest } = this.start(path));
    }
    const only = withoutSlashes(path);
    const anyName = wild(only) || /^\.+$/.test(only) || path.startsWith("\\$");
    const code = path.startsWith("\\") || /^[*?[.]/.test(only);
    // `\w*`, `\..` or `\$x` in a regex, `/*` in code. Not `/et*`.
    if (used === "text" && kind === "root" && anyName && code && !SLASH.test(only)) return null;
    if (WINDOWS && path.startsWith("\\??\\")) return this.outside(word);
    // From a root, a variable after what the scan ended is a name in the folder that leads to.
    const fromRoot = kind === "root" || kind === "nowhere";
    const joins = fromRoot && [used, this.used(span)].includes("argument") && this.glued(at);
    const joinable = used === "argument" && !joins;
    if (kind === "nowhere" && joinable && !isSlash(path.at(-1))) {
      // The start of a name in Git Bash's root, which the shell may join to the rest.
      const [name, ...more] = namesOf([], path);
      if (more.length === 0 && GIT_BASH_ROOT.some((it) => it.startsWith(name.toLowerCase()))) {
        return this.outside(word);
      }
    }
    const starts = this.starts(at, used, path);
    if (!starts) return this.outside(word);
    const climbs = kind === "root"
      ? leavesItsFolder(path)
      : (kind === "here" || kind === "drive-folder") && path.split(SLASH).includes("..");
    const last = path.split(SLASH).at(-1);
    return first(starts, ({ root, names }) => {
      try {
        const known = joins ? names : this.known(span, path, used, next, names);
        return this.placed(word, used, next, { root, names, known, climbs, last, path, joinable });
      } catch (error) {
        if (!(error instanceof Doubt)) throw error;
        if (error.error === TOO_MANY) return TOO_MANY;
        return error.error === null ? this.outside(word) : this.unknown(word, error.error);
      }
    });
  }

  /** Why `word` is refused for one of the places it may lead to, whose names are surely `known`. */
  placed(word, used, next, { root, names, known, climbs, last, path, joinable }) {
    const place = joined(root, names);
    this.walked(place);
    const resolved = this.real(place);
    const secret = `${word} may contain credentials`;
    const profile = inProfile(this.root, resolved, this.profiles);
    const own = namesFrom(this.root, resolved);
    if (own) return profile || sensitive(own) || sensitive([last]) ? secret : null;
    // A link in the workspace that leads out is there.
    if (within(place, this.root) || (climbs && used === "argument")) return this.outside(word);
    if (this.search(root, known)
      || (known.length === 1 && this.goesOn(root, known[0], path, joinable, next))) {
      return this.outside(word);
    }
    return profile || sensitive(names) ? secret : null;
  }

  /**
   * Whether `rest`, what follows the `\\` of a word at `at` in text, names another machine and a
   * folder on it, or a device, rather than an escape (`\\s+\.`, or in a script `\\n\\n`).
   */
  namesMachine(at, rest) {
    const slash = rest.search(SLASH);
    if (slash === -1) return false;
    const host = rest.slice(0, slash);
    const more = rest.slice(slash + 1);
    if (host === "?" || host === ".") return true;
    const oneLetter = /^[^](?![\p{Alphabetic}\p{N}])/u;
    const escapes = this.inScript(at) && isSlash(more[0]) && (host.length === 1 || oneLetter.test(more.slice(1)));
    return !/[\p{White_Space}+*?[\]^|<>"']/u.test(host) && !escapes;
  }

  outside(word) {
    return `${word} is outside the workspace ${this.root}: name files in the workspace (your temp folder is ${TEMP_DIR})`;
  }

  unknown(word, error) {
    return `${this.outside(word)}, or may be: Proofkin can't look there (${error})`;
  }
}

/** What `why` first says of one of `items`, or null. */
function first(items, why) {
  for (const item of items) {
    const reason = why(item);
    if (reason) return reason;
  }
  return null;
}
