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
import { likelyRegexes, plainCommands, quotedArguments, rangeOperator, CURLY_QUOTES } from "./shell_patterns.mjs";
import { commandWords, namesProfiles, wildcardMatches } from "./shell_words.mjs";
import { inTemp } from "./shell_writes.mjs";

const WINDOWS = process.platform === "win32";

// The commands that change the shell's folder.
const CHANGERS = ["cd", "chdir", "pushd", "popd", "push-location", "pop-location", "set-location", "sl"];
// What changes a script's folder, or may make a changer something else, wherever a word has it.
const HIDDEN_CHANGERS = ["chdir", "currentdirectory", "cdpath"];
// The programs and commands that run text they are given as commands.
const SHELLS = ["cmd", "powershell", "pwsh", "bash", "sh", "zsh", "wsl", "iex", "invoke-expression", "eval"];
// What a word that hands text to a shell holds in PowerShell.
const SHELL_NAMES = ["comspec", "scriptblock", "invokescript"];
// The commands that make a drive, whose letter then leads where the command says.
const DRIVE_MAKERS = ["new-psdrive", "ndr", "subst", "mountvol"];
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

/** If `word` is a URL, whether it is a file's, and what follows its scheme, as a path. */
function url(word) {
  const found = /^([A-Za-z0-9+\-.]{2,}):\/\/([^]*)$/.exec(word);
  if (!found) return null;
  return { file: found[1].toLowerCase() === "file", path: WINDOWS ? found[2].replace(/^\/+/, "") : found[2] };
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
  if (slashes > 1 && rest !== "") return { kind: "network", rest };
  if (gitBash && word.startsWith("/")) return inGitBash(word);
  return { kind: slashes === 0 ? "here" : "root", rest: word };
}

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

/** The words of `text` as a shell may name a command: letters, digits, `-`, `_` and `$`. */
const named = (text) => [...text.matchAll(/[A-Za-z0-9\-_$]+/g)];
/** `text` in lowercase, as a shell reads its names: without the escapes it drops from one. */
const unescaped = (text) => text.toLowerCase().replace(/[`^]/g, "");
/** How often `c` is in `text`. */
const count = (text, c) => text.split(c).length - 1;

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
    return first([...words, ...this.wholeWords()], ([span, word]) => this.writtenWord(span, word));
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
    const full = kind === "drive" || (kind === "root" && !WINDOWS)
      || (kind === "network" && this.namesMachine(span.start, rest))
      || (kind === "elsewhere" && namesOf([], rest).length > 1);
    if (full) return this.judge(span, path, "text", this.after(span.end));
    return sensitive(path.split(/[/\\]/).filter(Boolean)) ? `${word} may contain credentials` : null;
  }

  start(word) {
    return start(word, this.gitBash);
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

  /** Where the full path `path` leads, links followed: from the workspace on if it is in it. */
  walked(path, links = { followed: 0 }) {
    const names = namesIn(path);
    if (within(path, this.root)) {
      return this.walk(this.root, names.slice(namesIn(this.root).length).join("/"), links);
    }
    return this.walk(rootOf(path), names.join("/"), links);
  }

  /** Every place that `names` lead to from `from`, their wildcards read as a shell reads them. */
  matching(from, names) {
    let left = MOST_NAMES;
    let found = [from];
    for (const name of names) {
      const next = [];
      const add = (place) => {
        if (place !== null) next.push(place);
      };
      const pattern = name.toLowerCase();
      for (const dir of found) {
        add(this.step(dir, name, { followed: 0 }));
        if (!wild(name)) continue;
        for (const entry of entries(dir)) {
          if (left === 0) throw new Doubt("its wildcard has too much to match");
          left -= 1;
          if (entry !== name && wildcardMatches(pattern, entry.toLowerCase())) {
            add(this.step(dir, entry, { followed: 0 }));
          }
        }
      }
      found = next;
    }
    return found;
  }

  /**
   * Whether something is where `names` lead from the root `root`: a file or folder, or the folder it
   * would be in, unless that is the root itself.
   */
  search(root, names) {
    if (names.length === 0) return true;
    return this.matching(root, names.length > 1 ? names.slice(0, -1) : names).length > 0;
  }

  /**
   * The folder the command is in from the start and after each command that surely changes it, to a
   * folder that is there and in the workspace. Null if one goes where this can't tell.
   */
  follow() {
    const moves = [{ at: 0, folder: this.root }];
    const pushed = [];
    for (const { words, end } of plainCommands(this.text, this.ps)) {
      if (words.length === 0) return null;
      const name = words[0].toLowerCase();
      const args = words.slice(1);
      if (COMPOUNDS.includes(name)) break;
      if (!CHANGERS.includes(name)) continue;
      const here = moves.at(-1).folder;
      let folder;
      if (name === "popd" || name === "pop-location") {
        folder = args.length === 0 ? pushed.pop() : null;
      } else if (args.length === 1) {
        folder = this.folder(here, args[0]);
      } else if (args.length === 2 && ["-path", "-literalpath"].includes(args[0].toLowerCase())) {
        folder = this.folder(here, args[1]);
      }
      if (!folder) return null;
      if (name === "pushd" || name === "push-location") pushed.push(here);
      moves.push({ at: end, folder });
    }
    return moves;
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
    const links = { followed: 0 };
    try {
      const found = this.walked(place, links);
      if (found === null || links.followed > 0 || !statSync(found).isDirectory()) return null;
    } catch {
      return null;
    }
    return namesFrom(this.root, real(place)) ? place : null;
  }

  /** The workspace's root and every folder the command names, from there or from another one. */
  namedFolders() {
    const folders = [this.root];
    for (const [, word] of commandWords(this.text)) {
      for (const here of [...folders]) {
        if (folders.length >= MOST_FOLDERS) return folders;
        const folder = this.folder(here, word);
        if (folder && !folders.includes(folder)) folders.push(folder);
      }
    }
    return folders;
  }

  /** The folders the word at `at` may count from. */
  from(at, used) {
    if (!this.moves) return this.folders;
    let now = this.moves.length - 1;
    while (now > 0 && this.moves[now].at > at) now -= 1;
    const later = this.moves.slice(now).map(({ folder }) => folder);
    if (later.length === 1) return later;
    const before = this.text.slice(0, at);
    const statement = Math.max(before.lastIndexOf(";"), before.lastIndexOf("\n")) + 1;
    // What a block, a string or a variable holds may be used only later.
    const held = used === "text"
      || count(before, "{") > count(before, "}")
      || count(before, "(") > count(before, ")")
      || before.includes("=", statement);
    return held ? later : later.slice(0, 1);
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
    const rest = this.setsTemp ? null : inTemp(word);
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
    try {
      for (const { root, names } of this.starts(at, "text", path) ?? []) {
        for (let end = 1; end <= names.length; end += 1) {
          if (!wild(names[end - 1])) continue;
          for (const place of this.matching(root, names.slice(0, end))) {
            const name = basename(place).toLowerCase();
            found.proofkin ||= name === REPOSITORY_DIR;
            found.profiles ||= name === PROFILES_DIR;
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
    const { kind, drive, rest } = this.start(path);
    if (kind === "network" || kind === "elsewhere") return null;
    if (kind === "nowhere") return [];
    const here = this.from(at, used);
    const fromHere = () => (
      here.map((folder) => ({ root: rootOf(folder), names: namesOf(namesIn(folder), rest) })));
    if (kind === "here") return fromHere();
    if (kind === "root") {
      const found = [...new Set(here.map(rootOf))].map((root) => ({ root, names: namesOf([], rest) }));
      // Nothing is above a root: it is the rest of a path (`"${dir}/../x"`).
      return leavesItsFolder(path) ? [...found, ...fromHere()] : found;
    }
    const root = `${drive}:\\`;
    const local = this.local(root);
    if (local === null && !this.makesDrives) return [];
    if (!local) return null;
    const found = [{ root, names: namesOf([], rest) }];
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
      );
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
    if (link) return link.file ? this.judge(span, link.path, "argument", next) : null;
    if (onlySlashes(word) && used === "argument" && this.glued(at)) return null;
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
    if ((isSlash(word[1]) && word.length > 2) || leavesItsFolder(word)) return true;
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
      if (/['"`^]/.test(m[0])) {
        found.push([span, m[0].replace(/['"`^]/g, "")]);
      } else if (!this.ps && m[0].includes("\\") && this.used(span) === "argument") {
        // Outside quotes a POSIX shell drops an escape (`/e\tc`) and the line end after it.
        found.push([span, m[0].replace(/\\\n?/g, "")]);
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
    if (path !== word && leavesItsFolder(inTemp(word))) return this.outside(word);
    path = this.led(span, path);
    let { kind, rest } = this.start(path);
    if (kind === "network" && used === "text" && !this.namesMachine(at, rest)) {
      path = path.slice(path.length - rest.length - 1);
      ({ kind, rest } = this.start(path));
    }
    const only = withoutSlashes(path);
    const anyName = wild(only) || /^\.+$/.test(only) || path.startsWith("\\$");
    // `\w*`, `\..` or `\$x` in a regex, `/*` in code.
    if (used === "text" && kind === "root" && anyName && !SLASH.test(only)) return null;
    if (WINDOWS && path.startsWith("\\??\\")) return this.outside(word);
    const starts = this.starts(at, used, path);
    if (!starts) return this.outside(word);
    const climbs = kind === "root"
      ? leavesItsFolder(path)
      : (kind === "here" || kind === "drive-folder") && path.split(SLASH).includes("..");
    const last = path.split(SLASH).at(-1);
    // From a root, a variable after what the scan ended is a name in the folder that leads to.
    const joins = kind === "root" && [used, this.used(span)].includes("argument") && this.glued(at);
    return first(starts, ({ root, names }) => {
      try {
        const known = joins ? names : this.known(span, path, used, next, names);
        return this.placed(word, used, next, { root, names, known, climbs, last });
      } catch (error) {
        if (!(error instanceof Doubt)) throw error;
        return error.error === null ? this.outside(word) : this.unknown(word, error.error);
      }
    });
  }

  /** Why `word` is refused for one of the places it may lead to, whose names are surely `known`. */
  placed(word, used, next, { root, names, known, climbs, last }) {
    const place = joined(root, names);
    this.walked(place);
    const resolved = real(place);
    const secret = `${word} may contain credentials`;
    const profile = inProfile(this.root, resolved, this.profiles);
    const own = namesFrom(this.root, resolved);
    if (own) return profile || sensitive(own) || sensitive([last]) ? secret : null;
    // A link in the workspace that leads out is there.
    if (within(place, this.root) || (climbs && used === "argument")) return this.outside(word);
    if (this.search(root, known) || (known.length === 1 && goesOn(root, known[0], next))) {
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
    return more !== "" && !/[\p{White_Space}+*?[\]^|<>"']/u.test(host) && !escapes;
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

/**
 * Whether a name in `root` starts with `name` and goes on with `next`, where the scan ended the word:
 * `C:\Program` of `C:\Program Files`.
 */
function goesOn(root, name, next) {
  if (next === undefined || !" (){},;=&'`".includes(next)) return false;
  const longer = `${name}${next}`.toLowerCase();
  return entries(root).some((it) => it.toLowerCase().startsWith(longer));
}
