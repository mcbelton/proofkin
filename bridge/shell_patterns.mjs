// The words of a shell command that hold a regex pattern rather than a path it reads, and the
// parts a shell splits a command into: a port of src/llm/policy/patterns.rs, function by function,
// so that Claude's commands are read as Copilot's are (#4822). Change the two together; the tables
// in tests/fixtures/shell_commands_*.json check both. `ps`: whether the shell is PowerShell. A span
// is `{ start, end }`, in UTF-16 units.

// PowerShell's operators whose right operand is a regex.
export const OPERATORS = ["replace", "match", "notmatch", "split"].flatMap((name) => [`-${name}`, `-c${name}`, `-i${name}`]);
// PowerShell's assignments, which an expression may start with (`$y = $x -replace ...`).
const ASSIGNMENTS = ["=", "+=", "-=", "*=", "/=", "%=", "??="];
// The commands whose pattern `spans` finds.
const SEARCHES = ["rg", "grep", "findstr", "select-string", "sls"];
// The commands that run code they read or are given, which may define any command.
const LOADERS = [".", "source", "import-module", "ipmo", "invoke-expression", "iex", "eval"];
// PowerShell's commands that define an alias.
const ALIASERS = ["set-alias", "sal", "new-alias", "nal"];
// PowerShell's keywords and commands that run the `{ ... }` after them in PowerShell.
const BLOCK_RUNNERS = ["%", "?", "foreach-object", "where-object", "foreach", "where", "else", "try", "finally", "do"];
// What ends a part of a command that runs as a command of its own, or a redirection's target.
const BOUNDARIES = ";|&(){}<>\n\r";
// What a POSIX shell takes before a command's name.
const BEFORE_COMMANDS = ["!", "builtin", "command", "do", "elif", "else", "if", "then", "time", "until", "while"];
// Curly quotes, which PowerShell reads as quotes too.
export const CURLY_QUOTES = /[\u2018-\u201F]/;

// Options that take a value. Only those: an option counted here that takes none would move the
// pattern's place, and a file it reads could pass for the pattern. One missing in a long list would
// make its value the pattern (`--hostname-bin`'s program).
const RG_SHORT = "ABCEMTdefgjmrt";
const RG_LONG = [
  "after-context", "before-context", "color", "colors", "context", "context-separator",
  "dfa-size-limit", "encoding", "engine", "field-context-separator", "field-match-separator",
  "file", "generate", "glob", "hostname-bin", "hyperlink-format", "iglob", "ignore-file",
  "max-columns", "max-count", "max-depth", "max-filesize", "maxdepth", "path-separator", "pre",
  "pre-glob", "regex-size-limit", "regexp", "replace", "sort", "sortr", "threads", "type",
  "type-add", "type-clear", "type-not",
];
// In GNU's grep and BSD's alike (not `-C`, whose value BSD's grep may leave out).
const GREP_SHORT = "ABDdefm";
const GREP_LONG = [
  "after-context", "before-context", "binary-files", "devices", "directories", "exclude",
  "exclude-dir", "exclude-from", "file", "group-separator", "include", "label", "max-count",
  "regexp",
];
// git's own options, before its subcommand, that take a value apart from them.
const GIT_VALUES = [
  "-C", "-c", "--attr-source", "--config-env", "--git-dir", "--namespace", "--shallow-file",
  "--super-prefix", "--work-tree",
];
const GIT_GREP_SHORT = "ABCefm";
const GIT_GREP_LONG = [
  "after-context", "before-context", "context", "file", "max-count", "max-depth", "regexp",
  "threads",
];
// The words among `git grep`'s options that combine patterns. Not `--or`, which it drops.
const GIT_GREP_OPERATORS = ["(", ")", "--and", "--not"];
const GIT_LOG_SHORT = "GILOSln";
const GIT_LOG_LONG = [
  "after", "anchored", "author", "before", "color-moved-ws", "committer", "date",
  "decorate-refs", "decorate-refs-exclude", "diff-algorithm", "diff-filter", "diff-merges",
  "dst-prefix", "encoding", "exclude", "exclude-hidden", "find-object", "glob", "grep",
  "grep-reflog", "ignore-matching-lines", "inter-hunk-context", "line-prefix", "max-age",
  "max-count", "max-depth", "min-age", "output", "output-indicator-context",
  "output-indicator-new", "output-indicator-old", "rotate-to", "since", "since-as-filter",
  "skip", "skip-to", "src-prefix", "stat-count", "stat-graph-width", "stat-name-width",
  "stat-width", "until", "word-diff-regex", "ws-error-highlight",
];
// The long options of `git log` whose value is a regex.
const GIT_LOG_REGEXES = ["author", "committer", "grep", "grep-reflog"];
// The options of `git log` and `git diff` that take no value apart from them, though the name of
// one of GIT_LOG_LONG starts with theirs.
const GIT_LOG_FLAGS = ["color", "color-moved", "decorate", "stat", "word-diff"];
const SELECT_STRING_SWITCHES = [
  "allmatches", "casesensitive", "list", "noemphasis", "notmatch", "quiet", "raw", "simplematch",
];
const SELECT_STRING_VALUES = [
  "context", "culture", "encoding", "exclude", "include", "inputobject", "literalpath", "path",
];

const isBlank = (c) => /^\p{White_Space}$/u.test(c);
const has = (list, name) => list.includes(name);
/** `text` without the characters of `set` at its end. */
function trimEnd(text, set) {
  let end = text.length;
  while (end > 0 && set.includes(text[end - 1])) end -= 1;
  return text.slice(0, end);
}
/** Each character of `text` with where it starts. */
function* charsOf(text) {
  for (let at = 0; at < text.length;) {
    const c = String.fromCodePoint(text.codePointAt(at));
    yield [at, c];
    at += c.length;
  }
}

/**
 * Where the shell command `text` holds a regex pattern rather than a path it reads: the operand of
 * a PowerShell operator, the value of `Select-String -Pattern` and the pattern of `rg`, `grep`,
 * `findstr` and git's searches. The files those commands search and the pattern files they read are
 * in none. A part of the command that this may read otherwise than its shell has none.
 */
export function spans(text, ps) {
  const found = [];
  const parsed = commands(text, ps);
  if (!parsed) return found;
  const { segments, gitIsGit } = parsed;
  segments.forEach((segment, i) => {
    const { args } = segment;
    if (segment.opaque || args.length === 0 || args.some((arg) => arg.unsure || arg.text === "--%")) return;
    // A program's arguments may take other roles by what a shell passes it; a cmdlet's only by a
    // splat.
    const rest = args.slice(1);
    const moved = rest.some((arg) => arg.moves) || continues(segments, i);
    const splat = rest.some((arg) => arg.lead === "@");
    const name = invoked(segment, text);
    let at;
    if (has(["rg", "grep", "findstr", "git"], name) && moved) at = [];
    else if (name === "rg") at = searched(args, RG_SHORT, RG_LONG, []);
    else if (name === "grep") at = searched(args, GREP_SHORT, GREP_LONG, []);
    else if (name === "git") at = gitIsGit ? git(args) : [];
    else if (name === "findstr") at = findstr(args);
    else if (name === "select-string" || name === "sls") at = splat ? [] : selectString(args);
    else at = operands(segment, ps);
    for (const arg of at.map((k) => args[k])) {
      if (arg && !arg.expands) found.push(arg.span);
    }
  });
  return found;
}

/**
 * Where the shell command `text` has the arguments that a search surely or likely takes for its
 * regex, past those of `spans`. Only a regex's escapes may be skipped in these, not their words.
 */
export function likelyRegexes(text, ps) {
  const regexes = [];
  const parsed = commands(text, ps);
  if (!parsed) return regexes;
  const { segments, gitIsGit } = parsed;
  segments.forEach((segment, i) => {
    const { args } = segment;
    if (segment.opaque || args.some((arg) => arg.unsure || arg.text === "--%")) return;
    const name = invoked(segment, text);
    let at = [];
    if (name === "rg") at = searched(args, RG_SHORT, RG_LONG, []);
    else if (name === "grep") at = searched(args, GREP_SHORT, GREP_LONG, []);
    else if (name === "findstr") at = findstr(args);
    else if (name === "select-string" || name === "sls") at = unnamedPattern(args);
    else if (name === "git" && gitIsGit) at = gitLogRegexes(args);
    // A comma at the end goes on with the list, and the command, on the next line.
    const sure = !args.slice(1).some((arg) => arg.moves) && !continues(segments, i) && !args.at(-1)?.listed;
    for (const arg of at.map((k) => args[k])) {
      if (arg && !arg.expands && (sure || !arg.text.includes(".."))) regexes.push(arg.span);
    }
  });
  return regexes;
}

/**
 * Where `text`, a PowerShell command, surely has the inside of a quoted string. It stops at the first
 * it can't be sure of, as every quote after it may then open or close another string (as
 * quoted_strings in src/llm/policy.rs).
 */
export function quotedStrings(text) {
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
 * Whether the shell command `text` may have a here-document: a `<<` that isn't surely in quotes
 * (`grep '^<<<<<<<' x`).
 */
function readsLines(text, ps) {
  if (!text.includes("<<")) return false;
  // A POSIX shell's escaped quotes may open and close other strings than these.
  const strings = !ps && /\\['"]/.test(text) ? [] : quotedStrings(text);
  let outside = 0;
  for (const { start, end } of strings) {
    if (text.slice(outside, start).includes("<<")) return true;
    outside = end;
  }
  return text.slice(outside).includes("<<");
}

/**
 * The parts of the shell command `text`, and whether `git` surely runs git in them. Null if a
 * search may run something else, or the command has a here-document, whose lines are what a command
 * reads, not commands of their own.
 */
function commands(text, ps) {
  if (readsLines(text, ps)) return null;
  const segments = split(text, ps);
  const runsGit = (segment) => !segment.opaque && invoked(segment, text) === "git";
  const gitIsGit = !redefines(segments, namesGit, runsGit, ps);
  // `git grep` names a search, but makes it nothing else.
  const redefined = redefines(segments, namesSearch, (segment) => gitIsGit && runsGit(segment), ps);
  return redefined ? null : { segments, gitIsGit };
}

/**
 * Whether the `..` at `span` in the shell command `text` is PowerShell's range operator between two
 * groups, where only an expression can stand: in the index of a variable or a group
 * (`$l[($a-1)..($b-1)]`), or first in a group or a block (`{ ($n-12)..($n+45) | ... }`). Anywhere
 * else it may be an argument of its own, so the folder above. An index counts only outside a
 * string: where every `"` before it opens or closes one of the `strings` surely closed, or is in
 * one.
 */
export function rangeOperator(text, span, strings) {
  if (text.slice(span.start, span.end) !== ".." || text[span.end] !== "(") return false;
  const head = text.slice(0, span.start);
  if (head.includes("`")) return false;
  let depth = 0;
  let group = null;
  for (let at = head.length - 1; at >= 0; at -= 1) {
    const c = head[at];
    if (c === ")") depth += 1;
    else if (c === "(") depth -= 1;
    else if (depth === 0) return false;
    // Only names, numbers, indexes and arithmetic: a quote may hold a parenthesis of its own.
    else if (!/[A-Za-z0-9$_.+\-*/[\] ]/.test(c)) return false;
    if (depth === 0) {
      group = at;
      break;
    }
  }
  if (group === null) return false;
  const before = trimEnd(head.slice(0, group), " \t");
  if (!before.endsWith("[")) return /[({]$/.test(before);
  const indexed = before.slice(0, -1);
  const inString = strings.some((s) => s.start <= span.start && span.end <= s.end)
    || CURLY_QUOTES.test(before)
    || [...before.matchAll(/"/g)].some((m) => !strings.some((s) => s.start <= m.index + 1 && m.index <= s.end));
  if (inString) return false;
  // The whole word before the index: a variable and its members, or a group.
  let from = indexed.length;
  while (from > 0 && /[A-Za-z0-9$_.]/.test(indexed[from - 1])) from -= 1;
  const word = indexed.slice(from);
  const around = indexed[from - 1];
  const variable = /^\$[A-Za-z_][^$]*$/.test(word)
    && !word.includes("..")
    && (around === undefined || isBlank(around) || "({;|".includes(around));
  // A group in a bare word (`a$(1)[...]`) is no value of its own.
  return variable || (indexed.endsWith(")") && !before.includes("$("));
}

/**
 * Where the PowerShell command `text` has a quoted `..` that is a statement of its own and that it surely only
 * shows: at its top or in a `ForEach-Object` block there, whose output nothing takes
 * (`1 | % { $_; '..' }`). Not where a pipe, an assignment, a redirection or a value in parentheses may hand it
 * on (`1 | % { '..' } | ls`, `$x = 1 | % { '..' }`), nor in any other block, nor where the command may make
 * `ForEach-Object` something else. `strings`: its quoted ones.
 */
export function shown(text, strings) {
  const dots = strings.filter((s) => text.slice(s.start, s.end) === "..");
  if (dots.length === 0) return [];
  // The command without what its quotes hold.
  let bare = "";
  let from = 0;
  for (const { start, end } of strings) {
    bare += text.slice(from, start - 1) + "_".repeat(end - start + 2);
    from = end + 1;
  }
  bare += text.slice(from);
  const names = (word) => word.split(/[\\/:]/).some((name) => has(["%", "foreach-object", "out-default"], name));
  if (/['"`#]/.test(bare) || /psdefaultparametervalues/i.test(text)
    || redefines(split(text, true), names, () => false, true)) {
    return [];
  }
  const goesNowhere = (end) => {
    let at = end;
    while (at < bare.length && isBlank(bare[at])) at += 1;
    return at === bare.length || ";}".includes(bare[at]);
  };
  const before = (end) => {
    let at = end;
    while (at > 0 && isBlank(bare[at - 1])) at -= 1;
    return at;
  };
  const inEach = (end) => {
    const to = before(end);
    const name = ["%", "foreach-object"].find((it) => bare.slice(Math.max(0, to - it.length), to).toLowerCase() === it);
    return name !== undefined && bare[before(to - name.length) - 1] === "|";
  };
  const found = [];
  // What is open, the command itself first: how many were found before it, whether only `shows` what it
  // puts out, and whether the statement so far assigns something.
  const open = [{ opener: null, first: 0, shows: true, assigns: false }];
  let next = 0;
  for (let at = 0; at < bare.length; at += 1) {
    const c = bare[at];
    const inner = open.at(-1);
    if (at === dots[next]?.start - 1) {
      const last = before(at);
      if ((last === 0 || ";{".includes(bare[last - 1])) && goesNowhere(dots[next].end + 1)) found.push(dots[next]);
      next += 1;
    } else if (c === ";") {
      inner.assigns = false;
    } else if (c === "=") {
      inner.assigns = true;
    } else if ("({[".includes(c)) {
      open.push({ opener: c, first: found.length, shows: c === "{" && !inner.assigns && inEach(at), assigns: false });
    } else if (")}]".includes(c)) {
      open.pop();
      if (inner.opener !== { ")": "(", "}": "{", "]": "[" }[c]) return [];
      if (!(inner.shows && goesNowhere(at + 1))) found.length = inner.first;
    }
  }
  if (open.length > 1) found.length = open[1].first;
  return found;
}

/**
 * What joins `segments[i]` to what comes before it. "start": nothing, as it starts a list of commands, the
 * first or after a `;` or a line end. "apart": a single `&`, which ends a list, or PowerShell's call
 * operator. "and", "or", "pipe". "redirect": it is a redirection's target. "group": a parenthesis or a
 * brace. A line end after an `&&`, `||` or `|` goes on with it.
 */
function joint(segments, i) {
  const empty = ({ args, redirect }) => args.length === 0 && !redirect;
  const lineEnd = ({ opener }) => opener === "\n" || opener === "\r";
  let at = i;
  if (lineEnd(segments[at])) {
    while (at > 0 && lineEnd(segments[at]) && empty(segments[at - 1])) at -= 1;
    if (!["&", "|"].includes(segments[at].opener)) return "start";
  }
  const { opener, redirect, at: from } = segments[at];
  const before = segments[at - 1];
  const after = (c) => before !== undefined && empty(before) && before.opener === c && before.at + 1 === from;
  if (redirect) return "redirect";
  if (opener === null || opener === ";") return "start";
  if (opener === "&") {
    if (after("&")) return "and";
    return after("|") ? "pipe" : "apart";
  }
  if (opener === "|") return after("|") ? "or" : "pipe";
  return "group";
}

/**
 * Whether a command ends with `segments[i]` and hands nothing on: nothing comes after it, or a `;`, a line
 * end, `&&` or `||`.
 */
function ends(segments, i) {
  const next = segments[i + 1];
  if (next === undefined || next.opener === null || ";\n\r".includes(next.opener)) return true;
  const after = segments[i + 2];
  return "&|".includes(next.opener) && next.args.length === 0
    && after?.opener === next.opener && after.at === next.at + 1;
}

/**
 * Whether the `&` that opens `segments[i]` puts the list before it in a shell of its own: not one of an
 * `&&`, a `|&` or a redirection (`&>x`), nor PowerShell's call operator, which has nothing or a `=` before
 * it. In a POSIX shell, what comes before it may end in `=` (`x= &`).
 */
function inBackground(segments, i, ps) {
  const { args, opener, at } = segments[i];
  const before = segments[i - 1];
  if (opener !== "&" || before === undefined || joint(segments, i) !== "apart") return false;
  const next = segments[i + 1];
  if (args.length === 0 && next && "&>".includes(next.opener) && next.at === at + 1) return false;
  const last = before.args.at(-1);
  return last ? !(ps && last.text.endsWith("=")) : [")", "}"].includes(before.opener);
}

/**
 * Where the shell command `text` has the first thing that `split` may read otherwise than the shell: a
 * comment, a here-document, PowerShell's `--%` or a curly quote. Its end if it has none.
 */
function readUpTo(text) {
  const unread = ["#", "<<", "--%"].map((it) => text.indexOf(it));
  return Math.min(text.length, ...[...unread, text.search(CURLY_QUOTES)].filter((at) => at !== -1));
}

/**
 * Where what a shell reads as one piece, opened at `at` in `text`, ends: past the quote or the
 * parenthesis or brace that closes it, also where it holds others (`"$(x "y")"`).
 */
export function past(text, at, ps) {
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

// What starts and what ends a POSIX shell's compound commands.
const OPENERS = ["if", "while", "until", "for", "select", "case"];
const CLOSERS = ["fi", "done", "esac"];

/**
 * Notes in `compounds`, for each compound command of a POSIX shell still open, how many parentheses and braces
 * were open where it started: those that `segment`, `depth` deep, starts are added, and the one it ends is
 * taken out.
 */
function compound(segment, text, depth, compounds) {
  if (segment.redirect) return;
  for (const [n, arg] of segment.args.entries()) {
    const word = text.slice(arg.span.start, arg.span.end);
    const closes = n === 0 && !segment.opaque && CLOSERS.includes(word);
    if (OPENERS.includes(word)) compounds.push(depth);
    else if (closes && compounds.at(-1) === depth) compounds.pop();
    if (!BEFORE_COMMANDS.includes(word)) return;
  }
}

/**
 * Where the list of commands that `rest` is in ends, outside any quotes and groups, and whether by a single
 * `&` (`apart`). Null where this can't tell.
 */
function listEnd(rest, ps) {
  // The last character before `i` that is no blank, comments left out.
  let last = "";
  for (let i = 0; i < rest.length; i += 1) {
    const c = rest[i];
    const before = rest[i - 1] ?? " ";
    if (c === (ps ? "`" : "\\")) {
      i += ps && rest.startsWith("\r\n", i + 1) ? 2 : 1;
    } else if ("'\"`({".includes(c)) {
      const end = past(rest, i, ps);
      const piece = rest.slice(i, end);
      // A comment or a here-document in a command of its own may hold a quote that opens nothing.
      const unread = piece.includes("<<") || (piece.includes("#") && /[({`]/.test(piece));
      if (end === rest.length || unread) return null;
      i = end - 1;
    } else if (c === ")" || c === "}") {
      return null;
    } else if (c === "#" && " \t\r\n;&|".includes(before)) {
      const end = rest.indexOf("\n", i);
      i = (end === -1 ? rest.length : end) - 1;
      continue;
    } else if (c === "&" && rest[i + 1] === "&") {
      i += 1;
    } else if (c === "&") {
      // One of a redirection or a `|&`, or PowerShell's call operator.
      const joins = rest[i + 1] === ">" || "<>|".includes(before) || (ps && "&|=".includes(last));
      if (!joins) return { at: i, apart: true };
    } else if (c === ";" || (c === "\n" && last !== "&" && last !== "|")) {
      return { at: i, apart: false };
    }
    if (!" \t\r\n".includes(c)) last = c;
  }
  return { at: rest.length, apart: false };
}

/**
 * Whether a single `&` may end the list of commands that `rest` is in, which starts at something that `split`
 * may read otherwise than the shell. `top`: whether that is in no group and no compound command.
 */
function mayRunApart(rest, top, ps) {
  const unread = ps && (/@['"]|<#|--%/.test(rest) || CURLY_QUOTES.test(rest));
  const end = top && !unread ? listEnd(rest, ps) : null;
  if (end && !/\b(?:if|while|until|for|select|case)\b/.test(rest.slice(0, end.at))) return end.apart;
  return /(?:^|[^&<>|])&(?:[^&>]|$)/.test(rest);
}

/**
 * The commands of the shell command `text` that surely run, one after the other, or with all that comes
 * before them in a list of `&&` (`x && cd y`): those in no group or block, that no `||` before them may
 * skip and nothing after them puts in a shell of their own (`cd x | y`, `cd x &`, `cd x && y &`,
 * `cd x && (y) &`). Up to the first thing that this may read otherwise than the shell. Each with its `words`
 * without their quotes and where it ends. `kept`: whether nothing before it may rename, remove or replace a
 * folder, which `keeps(name, args)` says of a command. `skippable`: whether a command after it may run
 * although it didn't (`x && cd y; z`).
 */
export function plainCommands(text, ps, keeps) {
  const limit = readUpTo(text);
  const segments = split(text, ps);
  const found = [];
  let depth = 0;
  let kept = true;
  // The first of `found` in this list, all of which a `&` at its end puts in a shell of its own.
  let list = 0;
  // Whether only `&&` and pipes joined the commands so far of this part of the list, which a `||` or a group
  // ends too, and the first of `found` in it.
  let joined = true;
  let part = 0;
  const endPart = () => {
    // What starts a list surely runs.
    for (const command of found.slice(part)) command.skippable = command.chained;
  };
  // The compound commands still open: a `;` in one ends no list around it.
  const compounds = [];
  for (const [i, segment] of segments.entries()) {
    if ("({".includes(segment.opener ?? " ")) depth += 1;
    else if (")}".includes(segment.opener ?? " ")) depth -= 1;
    const outside = compounds.length === 0;
    if (inBackground(segments, i, ps)) {
      // A `&` in a group may have taken some of this list already.
      found.length = Math.min(found.length, depth <= 0 && outside ? list : part);
      part = Math.min(part, found.length);
      list = Math.min(list, found.length);
    } else if (depth === 0 && outside && joint(segments, i) === "start") {
      list = found.length;
    }
    const last = segment.args.at(-1);
    if (!last) {
      // A `;` or a line end before a comment or the command's end.
      if ("(){}".includes(segment.opener ?? " ")) joined = false;
      continue;
    }
    const join = joint(segments, i);
    const goesOn = ["and", "pipe", "redirect"].includes(join);
    if (!goesOn) {
      endPart();
      part = found.length;
    }
    joined = join === "start" || (joined && goesOn);
    if (!ps) compound(segment, text, depth, compounds);
    if (last.span.end > limit || segment.args.some((arg) => arg.unsure)) {
      endPart();
      const top = depth === 0 && compounds.length === 0;
      if (mayRunApart(text.slice(segment.args[0].span.start), top, ps)) found.length = list;
      break;
    }
    const chained = joined && join === "and";
    if (depth === 0 && (join === "start" || chained) && ends(segments, i) && !segment.opaque) {
      const words = segment.args.map((arg) => arg.text);
      found.push({ words, end: last.span.end, kept, chained, skippable: false });
    }
    kept &&= keepsFolders(segment, text, ps, keeps);
  }
  return found;
}

// What may make a command another one.
export const DEFINES = /\b(?:alias|function|eval|source|enable)\b|\(\s*\)|(?:^|[;\n&|({])\s*\.\s/;
// The last argument of the command before it, in a POSIX shell: `$_`, `${_}`.
export const LAST = /\$\{?_(?!\w)/;

/**
 * Where the POSIX shell command `text` has the arguments that a command at its top only prints, and that no
 * other command is handed: `echo '///'`, but not `echo '///' | xargs ls`, `x=$(echo '///')`,
 * `printf -v x '///'` or `echo '///'; ls $_`. Nor in an `if`, a loop or a `case`, whose output may go on as a
 * whole, nor what it writes in a file that a command after it may read, or where `echo` may be a command of its
 * own or `exec` may send what it prints to a file. `prints(name)`: whether a command prints its arguments.
 */
export function printed(text, prints) {
  const limit = readUpTo(text);
  const read = text.slice(0, limit);
  if (DEFINES.test(read) || LAST.test(text) || /\bexec\b[^;]*[<>]/.test(read)) return [];
  const segments = split(text, false);
  const found = [];
  const compounds = [];
  let depth = 0;
  for (const [i, segment] of segments.entries()) {
    if ("({".includes(segment.opener ?? " ")) depth += 1;
    else if (")}".includes(segment.opener ?? " ")) depth -= 1;
    const [, ...args] = segment.args;
    const last = segment.args.at(-1);
    if (!last) continue;
    if (last.span.end > limit || segment.args.some((arg) => arg.unsure)) break;
    compound(segment, text, depth, compounds);
    const name = invoked(segment, text);
    if (name === null || !prints(name)) continue;
    // Where its output goes is past its redirections: `echo x 2>/dev/null | y`.
    let end = i;
    while (segments[end + 1]?.redirect) end += 1;
    // `2>&1` goes to another stream, `> 1` to a file.
    const file = ({ args: [to], opener }) => to !== undefined
      && !(opener === "&" && /^[12-]$/.test(to.text)) && !/^\/dev\/(?:null|stdout|stderr|tty)$/.test(to.text);
    const readLater = segments.slice(i + 1, end + 1).some(file)
      && segments.slice(end + 1).some((it) => it.args.length > 0);
    const sets = name === "printf" && args[0]?.text.startsWith("-");
    const starts = ["start", "and", "or"].includes(joint(segments, i));
    const handsOn = sets || readLater || !ends(segments, end);
    if (depth === 0 && compounds.length === 0 && starts && !segment.opaque && !handsOn) {
      found.push(...args.map((arg) => arg.span));
    }
  }
  return found;
}

/**
 * Where the POSIX shell command `text` has the arguments of a `mkdir` at its top, which makes folders and reads
 * nothing. None where `mkdir` may be a command of its own, or another may take its last argument (`$_`).
 */
export function madeFolders(text) {
  const limit = readUpTo(text);
  if (DEFINES.test(text.slice(0, limit)) || LAST.test(text)) return [];
  const segments = split(text, false);
  const found = [];
  let depth = 0;
  for (const [i, segment] of segments.entries()) {
    if ("({".includes(segment.opener ?? " ")) depth += 1;
    else if (")}".includes(segment.opener ?? " ")) depth -= 1;
    const last = segment.args.at(-1);
    if (!last) continue;
    if (last.span.end > limit || segment.args.some((arg) => arg.unsure)) break;
    const starts = ["start", "and", "or"].includes(joint(segments, i));
    if (depth === 0 && starts && !segment.opaque && invoked(segment, text) === "mkdir") {
      found.push(...segment.args.slice(1).map((arg) => arg.span));
    }
  }
  return found;
}

/**
 * Whether `segment` surely leaves every folder that is there where it is: a redirection's target,
 * values or assignments of them, or a command that `keeps` knows, its output perhaps assigned.
 */
function keepsFolders(segment, text, ps, keeps) {
  if (segment.redirect) return true;
  // A POSIX shell looks for a `cd`'s folder in those of CDPATH first.
  if (segment.opaque || segment.args.some((arg) => /^cdpath\+?=/i.test(arg.text))) return false;
  const raw = (arg) => text.slice(arg.span.start, arg.span.end);
  // PowerShell's variables and types' properties (`[Text.Encoding]::UTF8`), and assignments.
  const named = (arg) => /^(?:\$(?:env:)?\w+|\[[\w.]+\]::\w+)$/.test(raw(arg));
  const assigned = ps
    ? /^(?:\$(?:env:)?\w+|\[[\w.]+\]::\w+)=(?:['"]|\d+$|(?:\$(?:env:)?\w+|\[[\w.]+\]::\w+)$)/
    : /^[A-Za-z_]\w*=/;
  // A type's method may do anything: `[IO.Directory]::Move(...)`.
  const value = (arg) => text[arg.span.end] !== "("
    && (assigned.test(raw(arg)) || (ps && segment.opener !== "&" && (/['"0-9]/.test(arg.lead) || named(arg))));
  let { args } = segment;
  while (ps && args[1]?.text === "=" && named(args[0])) args = args.slice(2);
  if (args.every(value)) return true;
  return !/['"\\/]/.test(raw(args[0])) && keeps(command(args[0]), args.slice(1).map((arg) => arg.text));
}

// The commands that move or remove a folder.
const DISPLACERS = [
  "mv", "move", "mi", "move-item", "ren", "rni", "rename-item", "rm", "rmdir", "rd", "ri", "del", "erase",
  "remove-item",
];

/**
 * Where the shell command `text` has a part that may move or remove the folder it is in, or one above
 * that: a part that names one of DISPLACERS, also after another command (`git mv`, `sudo rm`,
 * `xargs mv`), or a .NET method that moves one, unless every other word of it surely leads into that
 * folder (`rm -rf dist`). `runsText`: whether a shell may run quoted text.
 */
export function displacing(text, ps, runsText) {
  const displaces = (arg) => {
    const lower = plain(arg, ps);
    return lower.endsWith("::move") || lower.endsWith(".moveto") || has(DISPLACERS, program(lower))
      || (runsText && lower.split(/[\p{White_Space};|&(){}'"]/u).some((word) => has(DISPLACERS, program(word))));
  };
  const leadsBelow = (arg) => !arg.unsure && !/[$%~:@]|\.\.|^[/\\]|^[./\\]*$/.test(arg.text);
  const segments = split(text, ps);
  return segments.filter(({ args, opener }, i) => {
    const moved = args.filter(displaces);
    if (moved.length === 0) return false;
    const piped = opener === "|" && segments[i - 1]?.args.length !== 0;
    // A value in parentheses or a block may name any folder.
    const goesOn = has(["(", "{"], segments[i + 1]?.opener);
    return piped || goesOn || moved.some((arg) => /\p{White_Space}/u.test(arg.text))
      || !args.every((arg) => moved.includes(arg) || leadsBelow(arg));
  }).map(({ at }) => at);
}

/** The arguments of the shell command `text` that are written with quotes: `[span, text]` each. */
export function quotedArguments(text, ps) {
  return split(text, ps)
    .flatMap((segment) => segment.args)
    .filter((arg) => /['"]/.test(text.slice(arg.span.start, arg.span.end)))
    .map((arg) => [arg.span, arg.text]);
}

/**
 * The quoted arguments of the shell command `text` with a blank in them that read as one path, or the
 * value of an option that does: `[span, path]` each. Not those of a command that `prints(name)` says
 * only prints them, nor code or a sentence.
 */
export function quotedPaths(text, ps, prints) {
  return split(text, ps)
    .filter(({ args, redirect }) => redirect || !(args.length > 0 && prints(command(args[0]))))
    .flatMap(({ args }) => args)
    .filter((arg) => /['"]/.test(text.slice(arg.span.start, arg.span.end)))
    .map((arg) => [arg.span, arg.text.startsWith("-") ? arg.text.slice(arg.text.indexOf("=") + 1) : arg.text])
    .filter(([, path]) => /\p{White_Space}/u.test(path)
      && !/[;{}|<>'"\n\r]|\p{White_Space}\.\.[/\\]|\.\.\p{White_Space}/u.test(path));
}

/**
 * Where the shell command `text` goes to the home folder by a `cd` that names no folder: `cd`, `cd --`,
 * `command cd -P`. In PowerShell the other names of `Set-Location` do the same. Not after a pipe, which
 * hands it one or puts it in a shell of its own.
 */
export function bareChanges(text, ps) {
  const names = ps ? ["cd", "chdir", "sl", "set-location"] : ["cd"];
  const segments = split(text, ps);
  const found = [];
  segments.forEach(({ args, opener, redirect }, i) => {
    const before = segments[i - 1];
    const piped = opener === "|" && !(before?.args.length === 0 && before.opener === "|");
    if (redirect || piped || opener === ")" || opener === "}") return;
    const at = args.findIndex((arg) => ps || !has(BEFORE_COMMANDS, arg.text));
    if (at === -1) return;
    const name = ps ? command(args[at]) : args[at].text.replaceAll("\\", "");
    const next = segments[i + 1];
    // The stream of a redirection: `cd 2>/dev/null`.
    const stream = (arg) => next?.redirect && arg.span.end === next.at && /^[0-9]$/.test(arg.text);
    const bare = args.slice(at + 1).every((arg) => /^-./.test(arg.text) || stream(arg));
    if (has(names, name) && bare && !continues(segments, i)) found.push(args[at].span.start);
  });
  return found;
}

/**
 * The parts of the shell command `text` and their arguments, with `'` and `"` quoting as PowerShell
 * and POSIX shells read them. A part has what opened it (`opener`, null at the start) and where that
 * is (`at`), whether it may be no command of its own (`opaque`), whether it is a redirection's target (`redirect`) and its
 * `args`. An argument has its `span`, its `text` without quotes, the first character it is written
 * with (`lead`), whether an unquoted comma follows it (`listed`), whether a shell may split it
 * otherwise (`unsure`), whether it may expand it into other words (`expands`), and whether it may
 * make it other arguments or an option (`moves`).
 */
function split(text, ps) {
  const segments = [{ opener: null, at: 0, opaque: false, redirect: false, args: [] }];
  // For each `{` still open, whether the parts in it are opaque.
  const braces = [];
  let arg = null;
  let quote = null;
  for (const [at, c] of charsOf(text)) {
    const end = at + c.length;
    const variable = c === "$" && /^[\p{Alphabetic}\p{N}_{(@*#?!$]/u.test(text.slice(end, end + 2));
    if (quote) {
      arg.span.end = end;
      arg.moves ||= quote === '"' && variable;
      if (c === quote) quote = null;
      else arg.text += c;
      continue;
    }
    const boundary = BOUNDARIES.includes(c);
    // A POSIX shell keeps a comma in its word (`-e,`).
    const comma = ps && c === ",";
    if (!(boundary || comma || isBlank(c))) {
      arg ??= { span: { start: at, end }, text: "", lead: c, listed: false, unsure: false, expands: false, moves: false };
      arg.span.end = end;
      if (c === "'" || c === '"') {
        quote = c;
      } else {
        const wildcard = "*?[".includes(c);
        const starts = /^-*$/.test(arg.text);
        arg.expands ||= wildcard || c === "$";
        arg.moves ||= variable || (c === "@" && arg.text === "") || (!ps && wildcard && starts);
        arg.unsure ||= !ps && c === "\\";
        arg.text += c;
      }
      continue;
    }
    const segment = segments.at(-1);
    if (arg) segment.args.push(arg);
    arg = null;
    if (comma && segment.args.length > 0) segment.args.at(-1).listed = true;
    if (boundary) {
      const redirect = "<>".includes(c) || ("&|".includes(c) && at > 0 && "<>".includes(text[at - 1]));
      const opaque = opensOpaque(text, at, c, segment, braces, ps);
      segments.push({ opener: c, at, opaque, redirect, args: [] });
    }
  }
  if (arg) {
    arg.unsure ||= quote !== null;
    segments.at(-1).args.push(arg);
  }
  for (const each of segments.flatMap((segment) => segment.args)) {
    const raw = text.slice(each.span.start, each.span.end);
    // Windows PowerShell puts a quote after an argument with a blank in it, which a backslash escapes.
    const escapesEnd = each.text.endsWith("\\") && /\p{White_Space}/u.test(each.text);
    each.moves ||= ps && (each.text === "" || escapesEnd);
    // To PowerShell itself a backslash before a quote is one like any other: `'\\'`, or `"\\"` alone.
    const escaped = ps ? raw.includes('\\"') && !/^"[^"]*"$/.test(raw) : /\\['"]/.test(raw);
    each.unsure ||= escaped
      || /[`\n\r]/.test(raw)
      || CURLY_QUOTES.test(raw)
      || ["$(", "${", '""'].some((s) => raw.includes(s))
      || each.text.includes('"');
  }
  return segments;
}

/** The last character of `text` before `at` that isn't blank. */
function lastMark(text, at) {
  let end = at;
  while (end > 0 && isBlank(text[end - 1])) end -= 1;
  return text[end - 1] ?? "";
}

/**
 * Whether the part of a command that the boundary `c` at `at` opens is opaque. `segment` is the part
 * it ends, and `braces` whether each `{` still open holds opaque parts.
 */
function opensOpaque(text, at, c, segment, braces, ps) {
  const outer = braces.at(-1) ?? false;
  const last = text[at - 1] ?? "";
  const escaped = last === "\\" || last === "`";
  if (c === "{") {
    const opaque = outer || escaped || !runsBlock(segment, ps);
    braces.push(opaque);
    return opaque;
  }
  if (c === "}") {
    braces.pop();
    return true;
  }
  if (")<>".includes(c)) return true;
  if (c === "\n" || c === "\r") return outer || ["\\", "`", ","].includes(lastMark(text, at));
  // A redirection's `&` or `|` (`>&rg`, `>|rg`) opens its target, no command.
  if ("&|".includes(c) && (last === "<" || last === ">")) return true;
  return outer || escaped;
}

/**
 * Whether the shell itself runs the `{ ... }` that follows `segment`, rather than hand it to a
 * command as a word.
 */
function runsBlock(segment, ps) {
  if (segment.opaque) return false;
  const { args, opener } = segment;
  if (args.length === 0) return ps ? opener === "&" : opener === null || ";&|{\n\r".includes(opener);
  return args.length === 1 && ps && has(BLOCK_RUNNERS, args[0].text.toLowerCase());
}

const withoutExe = (name) => name.replace(/\.exe$/, "");

/** Whether `word`, in lowercase, names a search, perhaps in a path or an assignment. */
const namesSearch = (word) => word.split(/[\\/:=]/).some((name) => has(SEARCHES, withoutExe(name)));

/**
 * Whether `word`, in lowercase, names `git`, in a path only as its last name: a repository is often
 * in a folder named `git` (`D:\git\x`).
 */
const namesGit = (word) => word.split("=").some((part) => {
  const last = part.split(/[\\/:]/).filter(Boolean).at(-1);
  return last === "git" || last === "git.exe";
});

/**
 * Whether the command may make a program that `names` finds in a word run something else: it names
 * one after a command's name (unless `harmless` says that command defines none), assigns or defines
 * one, changes `PATH`, runs code that may define one, or defines what this can't read.
 */
function redefines(segments, names, harmless, ps) {
  const setsPath = (lower) => lower.split(",").includes("path")
    || ["path=", "path+=", "env:path"].some((s) => lower.includes(s));
  return segments.some((segment, i) => {
    const { args } = segment;
    const first = args[0];
    const lower = first ? plain(first, ps) : "";
    if (!harmless(segment) && args.slice(1).some((arg) => names(plain(arg, ps)))) return true;
    if ((lower.includes("function:") || lower.includes("alias:")) && names(lower)) return true;
    if (args.length === 1 && names(command(first)) && segments[i + 1]?.opener === "(") return true;
    if (segment.opener === "(" && first && `'"`.includes(first.lead) && names(lower)) return true;
    if (args.some((arg) => setsPath(plain(arg, ps)))) return true;
    if (first && has(LOADERS, program(lower))) return true;
    return definesUnread(segments, i, ps);
  });
}

/**
 * Whether the command in `segments[i]`, perhaps assigned, defines an alias or a function whose name
 * this can't surely read.
 */
function definesUnread(segments, i, ps) {
  const { args } = segments[i];
  let from = args.length;
  while (from > 0 && !has(ASSIGNMENTS, args[from - 1].text)) from -= 1;
  const [first, ...rest] = args.slice(from);
  if (!first) return false;
  const name = program(plain(first, ps));
  const aliaser = has(ALIASERS, name);
  const drive = (arg) => {
    const word = plain(arg, ps);
    return word.includes("alias:") || word.includes("function:");
  };
  const searches = name === "git" || has(SEARCHES, name);
  return (aliaser || (!searches && rest.some(drive)))
    && (rest.some((arg) => arg.moves || arg.unsure)
      || continues(segments, i)
      || (aliaser && segments[i].opener === "|"));
}

/** The text of `arg` in lowercase, and in PowerShell without its backticks, which it drops. */
function plain(arg, ps) {
  const lower = arg.text.toLowerCase();
  return ps ? lower.replaceAll("`", "") : lower;
}

/**
 * Which of the arguments of `segment` are the right operands of PowerShell's operators: only in an
 * expression from the segment's start, a chain of values and operators, perhaps assigned. A POSIX
 * shell runs `$x -split y` as a command.
 */
function operands(segment, ps) {
  const found = [];
  if (!ps || segment.opener === "&") return found;
  const { args } = segment;
  let wanted = true;
  for (let i = 0; i < args.length; i += 1) {
    if (wanted) {
      if (!/^[$'"@[0-9]/.test(args[i].lead)) break;
      if (i > 0 && operator(args[i - 1])) found.push(i);
      wanted = args[i].listed;
    } else if (operator(args[i]) || (i === 1 && has(ASSIGNMENTS, args[i].text))) {
      wanted = true;
    } else {
      break;
    }
  }
  return found;
}

const operator = (arg) => arg.lead === "-" && has(OPERATORS, arg.text.toLowerCase());

/** `word`, in lowercase, without its folder or `.exe`. */
const program = (word) => withoutExe(word.split(/[\\/]/).at(-1));

/** The name of the command that `arg` runs, in lowercase and without its folder or `.exe`. */
const command = (arg) => program(arg.text.toLowerCase());

/**
 * The name of the command that `segment` of the shell command `text` surely runs: one named bare,
 * not a program in a folder, which may be any program, and with quotes only after `&`.
 */
function invoked(segment, text) {
  const first = segment.args[0];
  if (!first) return null;
  const quoted = /['"]/.test(text.slice(first.span.start, first.span.end));
  const bare = !/[\\/]/.test(first.text);
  return bare && (!quoted || segment.opener === "&") ? command(first) : null;
}

/**
 * Whether the arguments of the command in `segments[i]` may go on past where that part ends: into a
 * value in parentheses or braces, or past a redirection's target (`rg x >out -f p`).
 */
function continues(segments, i) {
  for (let k = i + 1; k < segments.length; k += 1) {
    const next = segments[k];
    if (next.opener === "(" || next.opener === "{") return true;
    if (!next.redirect) return false;
    if (next.args.length > 1) return true;
  }
  return false;
}

/**
 * Which of `args`, an `rg` or `grep` command's, hold its pattern: the values of `-e` and `--regexp`,
 * or without them and `-f`/`--file`, its first argument that isn't an option. `short` and `long` are
 * its options that take a value, and `operators` the words among its options that combine patterns.
 * None in a command with a long option cut short, nor in one that takes no pattern (`rg --files`).
 */
function searched(args, short, long, operators) {
  const found = [];
  const positional = [];
  let given = false;
  let options = true;
  for (let i = 1; i < args.length; i += 1) {
    const arg = args[i].text;
    if (!options || arg === "-" || !arg.startsWith("-")) {
      if (options && has(operators, arg)) given ||= positional.length === 0;
      else positional.push(i);
    } else if (arg === "--" || arg === "--end-of-options") {
      options = false;
    } else if (arg.startsWith("--")) {
      const equals = arg.indexOf("=");
      const attached = equals !== -1;
      const name = attached ? arg.slice(2, equals) : arg.slice(2);
      const cutShort = !has(long, name) && long.some((option) => option.startsWith(name));
      if (cutShort || name === "files" || name === "type-list") return [];
      given ||= name === "regexp" || name === "file" || operators.some((it) => it.startsWith(arg));
      if (!attached && has(long, name)) i += 1;
      if (name === "regexp" && positional.length === 0) found.push(i);
    } else {
      const at = [...arg].findIndex((c, k) => k > 0 && short.includes(c));
      if (at === -1) continue;
      const c = [...arg][at];
      given ||= c === "e" || c === "f";
      if (at + 1 === [...arg].length) i += 1;
      if (c === "e" && positional.length === 0) found.push(i);
    }
  }
  if (!given && positional.length > 0) found.push(positional[0]);
  return found;
}

/**
 * Which of `args`, a `git` command's, hold the pattern of a search of its subcommand, found past
 * git's own options. git runs no alias in place of these subcommands.
 */
function git(args) {
  const at = subcommand(args);
  const name = args[at]?.text;
  const rest = args.slice(at);
  let found = [];
  if (name === "grep" && !rest.some(opensPager)) {
    found = searched(rest, GIT_GREP_SHORT, GIT_GREP_LONG, GIT_GREP_OPERATORS);
  } else if (name === "log") {
    found = pickaxe(rest, "GS", []);
  } else if (name === "diff") {
    found = pickaxe(rest, "G", []);
  }
  return found.map((i) => i + at);
}

/**
 * Which of `args`, a `git` command's, hold a regex of `git log` or `git diff`: as `git` finds them,
 * and the values of `git log`'s GIT_LOG_REGEXES. None where a shell may expand one of git's own
 * options, before the subcommand, into others.
 */
function gitLogRegexes(args) {
  const at = subcommand(args);
  const name = args[at]?.text;
  if (name === undefined || args.slice(0, at).some((arg) => arg.moves)) return [];
  let found = [];
  if (name === "log") found = pickaxe(args.slice(at), "GS", GIT_LOG_REGEXES);
  else if (name === "diff") found = pickaxe(args.slice(at), "G", []);
  return found.map((i) => i + at);
}

/** Where the subcommand is among `args`, a `git` command's; past the end if there is none. */
function subcommand(args) {
  let at = 1;
  while (args[at]?.text.startsWith("-")) at += has(GIT_VALUES, args[at].text) ? 2 : 1;
  return at;
}

/** Whether `arg` has `git grep`'s `-O`, perhaps after other short options: it names a program. */
function opensPager(arg) {
  if (!arg.text.startsWith("-")) return false;
  return [...arg.text.slice(1)].find((c) => c === "O" || c === "-" || GIT_GREP_SHORT.includes(c)) === "O";
}

/**
 * Which of `args`, a `git log` or `git diff` command's from its subcommand on, hold the value of one
 * of the short options `patterns` or the long options `regexes`. None from the first `--` or
 * `--end-of-options` on, and none in a command with a long option cut short, or with one that takes
 * a value after others in one argument (`-pS`): it may take the next.
 */
function pickaxe(args, patterns, regexes) {
  const found = [];
  const ending = args.findIndex((arg) => arg.text === "--" || arg.text === "--end-of-options");
  const end = ending === -1 ? args.length : ending;
  for (let i = 1; i < end; i += 1) {
    const arg = args[i].text;
    if (arg.startsWith("--")) {
      const name = arg.slice(2);
      const equals = name.indexOf("=");
      if (equals !== -1 && has(regexes, name.slice(0, equals))) {
        found.push(i);
      } else if (has(GIT_LOG_LONG, name)) {
        i += 1;
        if (has(regexes, name) && i < end) found.push(i);
      } else if (!has(GIT_LOG_FLAGS, name) && GIT_LOG_LONG.some((option) => option.startsWith(name))) {
        return [];
      }
    } else if (arg.startsWith("-") && arg.length > 1) {
      const option = arg[1];
      if (GIT_LOG_SHORT.includes(option)) {
        if (arg.length === 2) i += 1;
        if (patterns.includes(option) && i < end) found.push(i);
      } else if ([...arg.slice(1)].some((c) => GIT_LOG_SHORT.includes(c))) {
        return [];
      }
    }
  }
  return found;
}

/**
 * Which of `args`, a `findstr` command's, hold its strings: each `/C:` with its string, or without
 * `/C:` and `/G:`, its first argument that isn't an option.
 */
function findstr(args) {
  const lower = args.map((arg) => arg.text.toLowerCase());
  const option = (i) => /^[/-]/.test(lower[i]);
  const valued = (i) => (option(i) && lower[i].includes(":") ? lower[i].split(":")[0].at(-1) : undefined);
  const places = args.map((_, i) => i).slice(1);
  const strings = places.filter((i) => valued(i) === "c");
  if (strings.length > 0 || places.some((i) => valued(i) === "g")) return strings;
  return places.filter((i) => !option(i)).slice(0, 1);
}

/**
 * Which of `args`, a `Select-String` command's, hold the value of its `-Pattern` (`-Patt` and longer,
 * as PowerShell takes a parameter's name), with each item of a list. None after `--`.
 */
function selectString(args) {
  const found = [];
  for (let i = 1; i < args.length; i += 1) {
    const arg = args[i];
    if (arg.lead === "-" && arg.text === "--") break;
    const lower = arg.text.toLowerCase();
    const name = lower.split(":")[0];
    if (arg.lead !== "-" || name.length < "-patt".length || !"-pattern".startsWith(name)) continue;
    let at = lower.includes(":") ? i : i + 1;
    found.push(at);
    while (args[at]?.listed) {
      at += 1;
      found.push(at);
    }
  }
  return found;
}

/**
 * Which of `args`, a `Select-String` command's, hold its pattern given without `-Pattern`: the first
 * with no parameter's name, with each item of a list. None with a `-Pattern`, however cut short, nor
 * past a parameter this doesn't know, which may take it.
 */
function unnamedPattern(args) {
  // A parameter's name, and whether its value is the next argument (`-Path x`, `-Path: x`).
  const dash = /^[-\u2013\u2014\u2015]/;
  const parameter = (arg) => {
    if (!dash.test(arg.lead) || !dash.test(arg.text)) return null;
    const rest = arg.text.toLowerCase().slice(1);
    const colon = rest.indexOf(":");
    return colon === -1
      ? { name: rest, apart: true }
      : { name: rest.slice(0, colon), apart: colon + 1 === rest.length };
  };
  if (args.slice(1).some((arg) => "pattern".startsWith(parameter(arg)?.name ?? "-"))) return [];
  const listEnd = (from) => {
    let at = from;
    while (args[at]?.listed) at += 1;
    return at;
  };
  for (let i = 1; i < args.length;) {
    const found = parameter(args[i]);
    if (!found) {
      const end = listEnd(i);
      return Array.from({ length: end - i + 1 }, (_, k) => i + k);
    }
    if (has(SELECT_STRING_SWITCHES, found.name)) i += 1;
    else if (has(SELECT_STRING_VALUES, found.name)) i = listEnd(i + (found.apart ? 1 : 0)) + 1;
    else break;
  }
  return [];
}
