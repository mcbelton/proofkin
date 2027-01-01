// The text a shell command only puts in a file or prints, and surely doesn't run: a port of
// only_written in src/llm/policy/shell_writes.rs (#4822). Change the two together. `ps`: whether the
// shell is PowerShell. A span is `{ start, end }`, in UTF-16 units.
import { CURLY_QUOTES } from "./shell_patterns.mjs";

// The commands that print their arguments.
const PRINTERS = ["echo", "write", "write-output", "write-host"];
const POSIX_PRINTERS = ["echo", "printf"];
// The commands that write a file and run nothing.
const WRITERS = ["set-content", "add-content", "out-file", "tee-object", "tee"];
// The commands that take text from a pipe as text, and run nothing.
const TAKERS = ["out-null", "out-string", "out-host"];
const POSIX_TAKERS = ["cat", "head", "tail"];
// The commands that only read, whatever their arguments. Text from a pipe may name their files.
const READERS = [
  "get-content", "gc", "cat", "type", "get-childitem", "gci", "ls", "dir", "get-item",
  "get-filehash", "get-location", "pwd", "test-path", "select-string", "sls", "select-object",
  "select", "measure-object", "measure", "sort-object", "format-table", "format-list",
];
const POSIX_READERS = ["pwd", "ls", "wc", "grep", "diff", "stat", "true", "set"];
// The commands that change the folder, or make or remove files, and run nothing.
const MAKERS = [
  "set-location", "cd", "chdir", "sl", "push-location", "pushd", "pop-location", "popd",
  "new-item", "ni", "mkdir", "md", "remove-item", "rm", "del",
];
const POSIX_MAKERS = ["cd", "mkdir", "touch", "rm"];
// Git's subcommands that run no hook.
const GIT_READERS = ["status", "diff", "add", "log", "show", "grep", "ls-files", "rev-parse"];
// PowerShell's options of PRINTERS after which every quoted argument is still printed.
const PRINT_OPTIONS = ["-nonewline", "-noenumerate", "-foregroundcolor", "-backgroundcolor"];

// The commands that change the shell's folder.
export const CHANGERS = ["cd", "chdir", "pushd", "popd", "push-location", "pop-location", "set-location", "sl"];

// Cargo's subcommands that build, check or test what is there, and move no folder of it.
const CARGO_BUILDS = ["build", "check", "clippy", "doc", "fmt", "nextest", "test", "b", "c", "d", "t"];

/**
 * Whether the command `name`, in lowercase, with `args` surely leaves every folder that is there where
 * it is and as it is: it only reads, prints, builds with cargo, writes a file, makes a folder or goes
 * into one.
 */
export function keepsFolders(name, args) {
  // It may make a command's name another's: `Set-Content function:cd ...`.
  if (args.some((arg) => /(?:^|[:\\])(?:function|alias):/i.test(arg))) return false;
  // A link may take the place of a folder that isn't there yet.
  if (name === "new-item" || name === "ni") {
    return args.some((arg, i) => /^-(?:item)?type$/i.test(arg) && args[i + 1]?.toLowerCase() === "directory");
  }
  if (name === "git") return GIT_READERS.includes(args.find((arg) => arg !== "--no-pager"));
  if (name === "rg") return !args.some((arg) => arg.startsWith("--pre"));
  // Its own subcommands, which write in `target`: not what `cargo run` starts, nor an alias.
  if (name === "cargo") {
    const [subcommand] = args[0]?.startsWith("+") ? args.slice(1) : args;
    return CARGO_BUILDS.includes(subcommand) && !args.some((arg) => arg.startsWith("--config"));
  }
  return [
    PRINTERS, POSIX_PRINTERS, WRITERS, TAKERS, POSIX_TAKERS, READERS, POSIX_READERS, CHANGERS,
    ["mkdir", "md", "export"],
  ].some((names) => names.includes(name));
}

// The variables that hold the task's own temp folder. A POSIX shell reads their names by case, and
// Claude's sandbox sets only TMPDIR: TEMP and TMP may be this machine's or not set at all.
const TEMP = /^(?:\$env:(?:temp|tmp)|%(?:temp|tmp)%)([/\\][^\n]*)?$/i;
const POSIX_TEMP = /^\$TMPDIR([/\\][^\n]*)?$/;

/** What comes after the task's own temp folder in `word`, if it starts with one of its variables. */
export function inTemp(word, ps) {
  const found = (ps ? TEMP : POSIX_TEMP).exec(word);
  return found ? found[1] ?? "" : null;
}

/** Whether the command `name`, in lowercase, prints its arguments. */
export const prints = (name) => PRINTERS.includes(name) || POSIX_PRINTERS.includes(name);

/** Thrown where a command may be read otherwise than its shell does, or may run something. */
const UNSURE = new Error("unsure");
const unsure = () => {
  throw UNSURE;
};
/** `value`, or gives up if there is none. */
const sure = (value) => value ?? unsure();

/**
 * Where the shell command `text` has text that it only puts in a file or prints: what a quoted
 * string, a here-string or a here-document holds. None unless every command in `text` is one known
 * to run nothing, as any other may run what was written, and none where this can't surely read `text`
 * as its shell does.
 */
export function onlyWritten(text, ps) {
  try {
    return new Reader(text, ps).read().flatMap((pipeline) => texts(pipeline, ps));
  } catch (error) {
    if (error === UNSURE) return [];
    throw error;
  }
}

/** `text` with spaces for what is in `spans`, but for its line ends: the rest stays where it is. */
export function blanked(text, spans) {
  let found = "";
  let from = 0;
  for (const span of [...spans].sort((a, b) => a.start - b.start)) {
    if (span.end <= from) continue;
    const start = Math.max(from, span.start);
    found += text.slice(from, start) + text.slice(start, span.end).replace(/[^\n\r]/g, " ");
    from = span.end;
  }
  return found + text.slice(from);
}

/**
 * Reads a command into its pipelines, each a list of stages: `{ words, targets, input }`, the files
 * its output is redirected to and where the text of its here-documents is. A word has its `text`,
 * where what its quotes hold is (`quoted`, if one pair of them holds all of it), whether the shell
 * takes it as written (`plain`) and whether PowerShell's comma goes on with a list after it
 * (`listed`). Strict: it gives up on what may be read otherwise than its shell does, or may run a
 * command of its own.
 */
class Reader {
  constructor(text, ps) {
    this.text = text;
    this.ps = ps;
    this.at = 0;
    this.pipelines = [[newStage()]];
    this.documents = [];
  }

  read() {
    // PowerShell ends a line at a lone `\r` too, and a POSIX shell keeps one in its word.
    if ((this.ps ? /\r(?!\n)/ : /\r/).test(this.text) || this.text.includes("\0")) unsure();
    while (this.at < this.text.length) this.token(this.peek());
    if (this.documents.length > 0) unsure();
    return this.pipelines;
  }

  /** The character here, or undefined at the end. */
  peek() {
    const code = this.text.codePointAt(this.at);
    return code === undefined ? undefined : String.fromCodePoint(code);
  }

  sees(text, past = 0) {
    return this.text.startsWith(text, this.at + past);
  }

  eat(text) {
    const found = this.sees(text);
    if (found) this.at += text.length;
    return found;
  }

  blanks() {
    while (this.eat(" ") || this.eat("\t"));
  }

  stage() {
    return this.pipelines.at(-1).at(-1);
  }

  end() {
    this.pipelines.push([newStage()]);
  }

  token(c) {
    if (" \t\r".includes(c)) {
      this.at += 1;
    } else if (c === "\n") {
      this.at += 1;
      this.end();
      this.readDocuments();
    } else if (c === ";") {
      this.at += 1;
      this.end();
    } else if (c === "#") {
      const line = this.text.indexOf("\n", this.at);
      this.at = line === -1 ? this.text.length : line;
    } else if (c === "`" && this.ps) {
      if (!(this.eat("`\n") || this.eat("`\r\n"))) unsure();
    } else if (!this.ps && this.eat("\\\n")) {
      // The line goes on.
    } else if (this.eat("&&") || this.eat("||")) {
      this.end();
    } else if (c === "|" && !this.sees("|&")) {
      this.at += 1;
      this.pipelines.at(-1).push(newStage());
    } else if (c === "," && this.ps) {
      this.at += 1;
      sure(this.stage().words.at(-1)).listed = true;
    } else if (c === ">") {
      this.redirect();
    } else if (c === "<" && !this.ps) {
      this.input();
    } else if ((/[0-9]/.test(c) || (this.ps && c === "*")) && this.sees(">", 1)) {
      // The stream a redirection is of (`2>`).
      this.at += 1;
    } else {
      this.stage().words.push(this.word());
    }
  }

  redirect() {
    this.at += 1;
    this.eat(">");
    if (this.eat("&1") || this.eat("&2")) {
      if (!this.atEndOfWord()) unsure();
      return;
    }
    this.blanks();
    this.stage().targets.push(this.word());
  }

  input() {
    if (this.eat("<<<")) {
      this.blanks();
      const text = this.word().quoted;
      if (text) this.stage().input.push(text);
      return;
    }
    if (!this.eat("<<")) {
      this.at += 1;
      this.blanks();
      this.word();
      return;
    }
    const tabs = this.eat("-");
    this.blanks();
    const quote = ["'", '"'].find((it) => this.eat(it));
    const end = /^[A-Za-z0-9_]*/.exec(this.text.slice(this.at))[0];
    this.at += end.length;
    if (end === "" || (quote && !this.eat(quote)) || !this.atEndOfWord()) unsure();
    this.documents.push({ end, tabs, expands: !quote, of: this.stage() });
  }

  /** Reads the here-documents whose text starts here. */
  readDocuments() {
    for (const document of this.documents.splice(0)) {
      const start = this.at;
      let end;
      for (;;) {
        const at = this.at;
        const next = this.text.indexOf("\n", at);
        const line = this.text.slice(at, next === -1 ? this.text.length : next);
        this.at += line.length;
        const last = !this.eat("\n");
        if ((document.tabs ? line.replace(/^\t+/, "") : line) === document.end) {
          end = at;
          break;
        }
        // Nearly its end: a shell may read it so.
        if (last || line.trim() === document.end) unsure();
      }
      const text = this.text.slice(start, end);
      if (document.expands && ["`", "$(", "${", "\\\n"].some((s) => text.includes(s))) unsure();
      document.of.input.push({ start, end });
    }
  }

  atEndOfWord() {
    const c = this.text[this.at];
    return c === undefined || " \t\r\n;|&<>(){}".includes(c) || (this.ps && c === ",");
  }

  word() {
    const start = this.at;
    const word = { text: "", quoted: null, plain: true, listed: false };
    if (this.ps && (this.eat("@'") || this.eat('@"'))) {
      word.plain = false;
      word.quoted = this.hereString();
      if (!this.atEndOfWord()) unsure();
      return word;
    }
    let parts = 0;
    while (!this.atEndOfWord()) {
      const c = this.peek();
      if (c === "'" || c === '"') {
        word.quoted = this.string(c, word);
        parts += 1;
        continue;
      }
      // Bare text beside a quoted part.
      parts = 2;
      this.at += c.length;
      // A command of its own, or PowerShell's escape.
      if (c === "`") unsure();
      if (c === "\\" && !this.ps) {
        const next = this.peek();
        if (next === undefined || next === "\n") unsure();
        this.at += next.length;
        word.plain = false;
        word.text += next;
        continue;
      }
      if (c === "$" && /[({'"]/.test(this.text[this.at] ?? "")) unsure();
      // PowerShell reads other blanks, dashes and quotes as these.
      if (this.ps && !/^[ -~]$/.test(c)) unsure();
      word.plain &&= !"$*?[~".includes(c) && !(c === "@" && word.text === "");
      word.text += c;
    }
    const glued = parts > 1 && /['"]/.test(this.text[start]);
    if (this.at === start || (this.ps && (glued || word.text === "--%"))) unsure();
    if (parts > 1) word.quoted = null;
    return word;
  }

  /** Reads a quoted string, and where what it holds is. */
  string(quote, word) {
    this.at += 1;
    const start = this.at;
    for (;;) {
      const c = sure(this.peek());
      this.at += c.length;
      if (c === quote) {
        // PowerShell reads a doubled quote as one of the text.
        if (!(this.ps && this.peek() === quote)) return { start, end: this.at - 1 };
        this.at += 1;
      } else if (this.ps && CURLY_QUOTES.test(c)) {
        unsure();
      } else if (quote === '"') {
        if (c === (this.ps ? "`" : "\\")) {
          this.at += sure(this.peek()).length;
          word.plain = false;
        } else if (c === "`" || (c === "$" && /[({]/.test(this.text[this.at] ?? ""))) {
          unsure();
        }
        word.plain &&= c !== "$";
      }
      word.text += c;
    }
  }

  /** Reads a PowerShell here-string past its `@'` or `@"`, and where its lines are. */
  hereString() {
    const quote = this.text[this.at - 1];
    this.blanks();
    if (!(this.eat("\n") || this.eat("\r\n"))) unsure();
    const start = this.at;
    while (this.at < this.text.length) {
      if (CURLY_QUOTES.test(this.text[this.at]) && this.sees("@", 1)) unsure();
      if (this.sees(`${quote}@`)) {
        const end = this.at;
        this.at += 2;
        const held = this.text.slice(start, end);
        if (quote === '"' && ["$(", "${", "`\n", "`\r\n"].some((s) => held.includes(s))) unsure();
        return { start, end };
      }
      const next = this.text.indexOf("\n", this.at);
      this.at = next === -1 ? this.text.length : next + 1;
    }
    return unsure();
  }
}

function newStage() {
  return { words: [], targets: [], input: [] };
}

/** Where `stages`, a pipeline, has text it only writes. Gives up if a command may run something. */
function texts(stages, ps) {
  const [only] = stages;
  if (stages.length === 1 && only.words.length + only.targets.length + only.input.length === 0) return [];
  let found = [];
  let assigned = false;
  stages.forEach((stage, i) => {
    let { words } = stage;
    if (ps && i === 0 && words[1]?.text === "=") {
      if (!assignable(words[0])) unsure();
      assigned = true;
      words = words.slice(2);
    }
    const { written, takes } = command(words, stage, i === 0, ps);
    const others = words.filter((word) => !(word.quoted && written.includes(word.quoted)));
    if ([...others, ...stage.targets].some(namesGitFolder) || !stage.targets.every((to) => placed(to, ps))) {
      unsure();
    }
    // The next command may take what it is handed for the names of files.
    if (!takes) found = [];
    found.push(...written);
  });
  // What a variable holds may be used as anything later.
  return assigned ? [] : found;
}

/**
 * Where `words`, a command of a pipeline, its `first` or not, has text it writes (`written`), and
 * whether it `takes` what the pipe hands it as text. Gives up if it may run something.
 */
function command(words, stage, first, ps) {
  const [name, ...args] = words;
  if (!name) unsure();
  const quoted = (list) => list.map((word) => word.quoted).filter(Boolean);
  const nothing = { written: [], takes: false };
  if (ps && name.quoted) {
    // A string, or a list of them, on its own.
    const list = words.every((word, i) => word.quoted && word.listed === (i < words.length - 1));
    if (!(first && list)) unsure();
    return { written: quoted(words), takes: false };
  }
  if (ps && name.text.startsWith("$")) {
    // Its value on its own: not `$x='...'`, nor `$x++`.
    if (!(first && args.length === 0 && /^\$[A-Za-z0-9_:.]*$/.test(name.text))) unsure();
    return nothing;
  }
  if (!name.plain) unsure();
  const called = ps ? name.text.toLowerCase() : name.text;
  const is = (list, posix) => (ps ? list : posix).includes(called);
  if (is(PRINTERS, POSIX_PRINTERS)) {
    // `printf -v` gives a variable its text.
    const [format] = args;
    if (called === "printf" && (!format || format.text.startsWith("-") || !(format.plain || format.quoted))) unsure();
    return { written: !ps || printsAll(args) ? quoted(args) : [], takes: false };
  }
  if (is(WRITERS, [])) return { written: writtenValues(called, args), takes: true };
  if (is(TAKERS, POSIX_TAKERS)) return { written: [...stage.input], takes: true };
  if (called === "tee") {
    if (!args.every((file) => placed(file, ps))) unsure();
    return { written: [...stage.input], takes: true };
  }
  if (!harmless(called, args, first, ps, is)) unsure();
  return nothing;
}

/** Whether the command `name` with `args` runs nothing. */
function harmless(name, args, first, ps, is) {
  if (name === "export" && !ps) {
    // The step's own temp folder, which Proofkin names before each command.
    return args.every((arg) => /^(?:TMP|TEMP|TMPDIR)=/.test(arg.text));
  }
  if (name === "git") {
    const rest = args[0]?.text === "--no-pager" ? args.slice(1) : args;
    // `git grep -O` opens files in a program, among other letters too (`-nO`).
    const runs = (arg) => !arg.plain || /^-(?!-).*O/s.test(arg.text) || arg.text.startsWith("--op");
    return GIT_READERS.includes(rest[0]?.text) && !rest.some(runs);
  }
  // `rg --pre` runs a program on each file.
  if (name === "rg") return args.every((arg) => arg.plain && !/^--(?:pre|hostname-bin)/.test(arg.text));
  // After a pipe they may take the text for a path.
  if (is(MAKERS, POSIX_MAKERS)) return first && args.every((arg) => placed(arg, ps));
  return is(READERS, POSIX_READERS);
}

/** Whether one of PowerShell's PRINTERS surely prints every quoted one of `args`. */
function printsAll(args) {
  return args
    .filter((arg) => !arg.quoted && arg.text.startsWith("-"))
    .every((arg) => PRINT_OPTIONS.includes(arg.text.toLowerCase()));
}

/**
 * Where `args` of the PowerShell command `name`, one of WRITERS, have the text it writes. Gives up
 * unless it surely writes one file, whose name is plain.
 */
function writtenValues(name, args) {
  const given = [];
  const unnamed = [];
  let at = 0;
  // The next argument, with the rest of the list if a comma goes on with one.
  const values = () => {
    const found = [];
    do {
      found.push(sure(args[at]));
      at += 1;
    } while (found.at(-1).listed);
    return found;
  };
  while (at < args.length) {
    if (args[at].quoted || !args[at].text.startsWith("-")) {
      unnamed.push(...values());
      continue;
    }
    const option = args[at].text.toLowerCase();
    at += 1;
    if (["-append", "-force", "-noclobber", "-nonewline", "-passthru"].includes(option)) continue;
    let role;
    if (["-path", "-literalpath", "-filepath"].includes(option)) role = "target";
    else if (["-value", "-inputobject"].includes(option)) role = "text";
    else if (["-encoding", "-width"].includes(option)) role = "setting";
    else unsure();
    given.push(...values().map((word) => ({ role, word })));
  }
  let places = ["target"];
  if (name === "set-content" || name === "add-content") places = ["target", "text"];
  else if (name === "out-file") places = ["target", "setting"];
  const left = places.filter((role) => !given.some((it) => it.role === role));
  let more = null;
  for (const word of unnamed) {
    const role = more ?? sure(left.shift());
    more = word.listed ? role : null;
    given.push({ role, word });
  }
  const targets = given.filter((it) => it.role === "target");
  if (targets.length !== 1 || !placed(targets[0].word, true)) unsure();
  return given.filter((it) => it.role === "text" && it.word.quoted).map((it) => it.word.quoted);
}

/**
 * Whether giving `variable`, in PowerShell, a value changes nothing that a command runs: not
 * `$env:PATH`, `$function:x` or `$PSDefaultParameterValues`.
 */
function assignable(variable) {
  const name = variable.text.toLowerCase();
  if (variable.quoted || !name.startsWith("$")) return false;
  return /^\$(?!ps)[a-z0-9_]*$/.test(name) || name === "$env:temp" || name === "$env:tmp";
}

/**
 * Whether `word` surely names a place in the file system, or is an option: no variable but the temp
 * folder's, no wildcard, and none of PowerShell's other drives (`function:x`).
 */
function placed(word, ps) {
  if (ps && word.text.toLowerCase() === "$null") return true;
  const rest = inTemp(word.text, ps);
  const plain = rest === null ? word.plain : !/[$*?[`]/.test(rest);
  return plain && !(ps && [...(rest ?? word.text).matchAll(/:/g)].some((m) => m.index !== 1));
}

/**
 * Whether `word` names a `.git` folder, or a file `config` as a bare repository has at its top, whose
 * text names programs that git runs.
 */
function namesGitFolder(word) {
  const names = word.text.split(/[/\\:=]/).map((name) => name.replace(/[. ]+$/, "").toLowerCase());
  return names.at(-1) === "config" || names.some((name) => name === ".git" || name.startsWith("git~"));
}
