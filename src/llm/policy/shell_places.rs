//! Where the words of a shell command lead, for [`Workspace::check_command`] (#4822). A word is
//! refused for its place only when something is there outside the workspace: a file or folder by
//! its path, or the folder it would be in, unless that is the drive's root ([`search`]). A
//! relative path counts from the folder the command is in at that point ([`Folders`]). Best
//! effort, as the check it serves: the sandbox is what keeps a command in its workspace.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::{TEMP_DIR, Workspace, patterns, resolve, wildcard_matches};
use crate::work_folders::plain;

/// The commands that change the shell's folder.
pub(super) const CHANGERS: &[&str] = &[
    "cd",
    "chdir",
    "pushd",
    "popd",
    "push-location",
    "pop-location",
    "set-location",
    "sl",
];

/// Those of a POSIX shell, which tells `CD` from `cd` and has none of PowerShell's names for it.
const POSIX_CHANGERS: &[&str] = &["cd", "pushd", "popd"];

/// What changes a script's folder, or may make a changer something else, wherever a word has it.
const HIDDEN_CHANGERS: &[&str] = &["chdir", "currentdirectory", "cdpath"];

/// The programs and commands that run text they are given as commands.
const SHELLS: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "bash",
    "sh",
    "zsh",
    "dash",
    "ash",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "wsl",
    "iex",
    "invoke-expression",
    "eval",
];

/// The programs that hand a shell the text after `-c` or `--call`, and only then.
const CALLERS: &[&str] = &["npx", "npm"];

/// What a word that hands text to a shell holds in PowerShell.
const SHELL_NAMES: &[&str] = &["comspec", "scriptblock", "invokescript"];

/// The commands that make a drive, whose letter then leads where the command says.
const DRIVE_MAKERS: &[&str] = &["new-psdrive", "ndr", "subst", "mountvol"];

/// What a POSIX shell's compound commands start with: a changer after one may not run.
const COMPOUNDS: &[&str] = &[
    "do", "then", "else", "elif", "for", "while", "until", "if", "case", "select", "function",
    "trap",
];

/// Names Windows gives its devices in every folder, some with a digit after them (`com1`): no
/// file has one.
const DEVICES: &[&str] = &["con", "prn", "aux", "nul"];
const PORTS: &[&str] = &["com", "lpt"];

/// Where a command's output goes to no file.
const NO_FILES: &[&str] = &["/dev/null", "/dev/stdout", "/dev/stderr", "nul"];

/// How many names a wildcard may be compared with, and links a path may follow, before the
/// check can't tell where it leads.
const MOST_NAMES: usize = 20_000;
const MOST_LINKS: usize = 40;

/// How many of the words that a list in braces makes are read.
const MOST_LISTS: usize = 256;

/// How many places one command may have looked up ([`Lookups`]): a script's words may each count
/// from many folders.
const MOST_LOOKUPS: usize = 10_000;

/// How many variables may take their value from one another before the last may have none.
const MOST_VARIABLES: usize = 50;
const TOO_MANY: &str = "this command names too many places for Proofkin to look each one up: \
     write a long text with your file tools, or split the command";

/// What a model is told of a request that is refused only for its own session's folder (#5151).
pub(crate) const SESSION_REFUSAL: &str =
    "your session folder isn't reachable here: keep files in `.proofkin-tmp`";

/// The variables that a shell sets itself, or lets no command set, in lowercase.
const AUTOMATIC: &[&str] = &[
    "_",
    "args",
    "error",
    "event",
    "executioncontext",
    "false",
    "foreach",
    "home",
    "host",
    "input",
    "lineno",
    "matches",
    "myinvocation",
    "null",
    "oldpwd",
    "optarg",
    "pid",
    "ppid",
    "profile",
    "pshome",
    "pwd",
    "random",
    "reply",
    "seconds",
    "shellid",
    "switch",
    "this",
    "true",
    "uid",
    "euid",
];

/// The pattern that finds the path `folder`, an absolute one, with any [`slash`].
fn path_of(folder: &Path) -> Option<String> {
    let folder = plain(folder);
    let folder = folder.to_str()?;
    let names: Vec<String> = folder
        .split(slash)
        .filter(|name| !name.is_empty())
        .map(regex::escape)
        .collect();
    let case = if cfg!(windows) { "(?i)" } else { "" };
    let between = if cfg!(windows) { r"[\\/]+" } else { "/+" };
    let root = if folder.starts_with(slash) {
        between
    } else {
        ""
    };
    Some(format!("{case}{root}{}", names.join(between)))
}

/// The real path of `folder`, a session's own, unless it is a link, also one that leads nowhere.
fn unlinked(folder: &Path) -> Option<PathBuf> {
    if folder.is_symlink() {
        return None;
    }
    resolve(folder.parent()?, folder)
}

/// Whether `path`, names from the folder `from`, leads to a place in `own`, a real folder, or to
/// one that isn't there yet. [`step`] follows its links, so that none contacts another machine. One
/// that leads nowhere doesn't stay: what it names may be made later.
fn stays_in(own: &Path, from: &Path, path: &str) -> bool {
    let (mut at, mut links) = (plain(from), 0);
    for name in path.split(slash).filter(|name| !["", "."].contains(name)) {
        match step(&at, name, &mut links) {
            Ok(Some(next)) => at = next,
            Ok(None) if at.join(name).is_symlink() => return false,
            Ok(None) => break,
            Err(_) => return false,
        }
    }
    resolve(own, &at).is_some_and(|real| real.starts_with(own))
}

/// Whether a command that names `folder`, a session's own, may get out of it by a link: if it is
/// one, or holds one that leads elsewhere or nowhere, or if that can't be told. Any link counts,
/// as the command may reach it by a wildcard, a variable or a `cd`.
pub(super) fn links_out(folder: &Path) -> bool {
    let Some(own) = unlinked(folder) else {
        return true;
    };
    if !own.exists() {
        return false;
    }
    let (mut folders, mut seen) = (vec![own.clone()], 0);
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            return true;
        };
        for entry in entries {
            seen += 1;
            let Ok((name, kind)) =
                entry.and_then(|entry| Ok((entry.file_name(), entry.file_type()?)))
            else {
                return true;
            };
            let stays = |name: &str| stays_in(&own, &folder, name);
            let out = kind.is_symlink() && !name.to_str().is_some_and(stays);
            if out || seen > MOST_NAMES {
                return true;
            }
            if kind.is_dir() {
                folders.push(folder.join(name));
            }
        }
    }
    false
}

/// The path `path` with [`TEMP_DIR`] in place of `folder`, if it is that folder or in it; else as
/// it is, also if a name only starts with the folder's (`<folder> notes.txt`). The Copilot CLI may
/// list one with the variable it is given to (`$d=<folder>`). `None` if it goes on by a `..`, or if
/// a link leads it out of the folder. Like [`with_temp_for`], only to choose what a refusal says.
pub(super) fn path_with_temp_for(folder: &Path, path: &str) -> Option<String> {
    let start = Regex::new(&format!(r"^([$\w:{{}}]+=)?(?:{})", path_of(folder)?)).ok()?;
    let Some(found) = start.captures(path) else {
        return Some(path.to_owned());
    };
    let rest = &path[found[0].len()..];
    if !(rest.is_empty() || rest.starts_with(slash)) {
        return Some(path.to_owned());
    }
    let given = found.get(1).map_or("", |given| given.as_str());
    if rest.split(slash).any(|name| name.trim() == "..") {
        return None;
    }
    let own = unlinked(folder)?;
    stays_in(&own, &own, rest).then(|| format!("{given}{TEMP_DIR}{rest}"))
}

/// The shell command `text` with [`TEMP_DIR`] in place of each path of `folder`, an absolute one,
/// with any [`slash`]: as it is if it names none. `None` if it may lead elsewhere from there: to a
/// folder whose name only starts with the same text, or by a `..`. What its quotes add to the name
/// is for [`may_leave_temp`], and where links lead for [`links_out`]. Only to choose what a refusal
/// says, never to allow anything.
pub(super) fn with_temp_for(folder: &Path, text: &str) -> Option<String> {
    let path = Regex::new(&path_of(folder)?).ok()?;
    let (mut renamed, mut from) = (String::new(), 0);
    for found in path.find_iter(text) {
        let before = text[..found.start()].chars().next_back();
        let after = text[found.end()..].chars().next();
        let starts = before.is_none_or(|c| !c.is_alphanumeric() && !r"_-.~$%}/\:".contains(c));
        let ends = after.is_none_or(|c| slash(c) || delimits(c));
        if !starts || !ends {
            return None;
        }
        renamed += &text[from..found.start()];
        renamed += TEMP_DIR;
        from = found.end();
    }
    let splits = |c: char| c.is_whitespace() || r#"/\'"`;,|&<>(){}="#.contains(c);
    if from > 0 && text.split(splits).any(|name| name == "..") {
        return None;
    }
    Some(renamed + &text[from..])
}

/// What makes another path of one in a command: text added to it, its parent or another name.
static COMPUTES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)\+=|[\w'")}][ \t]*\+[ \t]*['"$(]|\b(?:split-path|dirname|getdirectoryname)\b"#,
        r"|[.-](?:ps)?parent\b|\bpsparentpath\b|[.-][ci]?replace\b|\.(?:substring|insert|remove)\b",
        r#"|['")][ \t]*-f\s|\s-[ci]?(?:join|split)\b"#,
    ))
    .expect("valid regex")
});

/// A variable of a shell, with the character before it in the first group.
static ANY_VARIABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)(^|.)(?:\$\{(?:env:)?\w+\}?|\$(?:env:)?\w+)").expect("valid regex")
});

/// Whether the shell command `text`, in which [`with_temp_for`] put [`TEMP_DIR`] for a folder, may
/// make a path beside that folder of it: `"$d-2/x"`, `.proofkin-tmp/.$d/x`, `Split-Path $d`. It
/// reads any variable as one that may hold the folder. Like that, only for what a refusal says.
pub(super) fn may_leave_temp(text: &str) -> bool {
    let named = named_folders(text);
    substitutes(text)
        || COMPUTES.is_match(&without_names(text, &named))
        || named.iter().any(|folder| {
            let joined = folder.variable
                && folder
                    .before
                    .ends_with(|c: char| c.is_alphanumeric() || "_-.".contains(c));
            // The value an assignment gives it is a word of its own.
            let given = folder.variable && folder.rest.starts_with('=');
            joined || !(given || folder.ends_plainly())
        })
}

/// Whether the command `text` may change a variable's value as it reads it, as a POSIX shell does:
/// `${d/own/other}`, `${d%/*}`, `${!d}`.
fn substitutes(text: &str) -> bool {
    text.split("${").skip(1).any(|rest| {
        let name = rest.split('}').next().unwrap_or_default();
        let name = name.strip_prefix("env:").unwrap_or(name);
        !name.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

/// Reads a command on to each of its words in turn, for the quotes around them.
struct Quotes<'a> {
    text: &'a str,
    at: usize,
    /// The quotes and parentheses still open, each with where it is, the innermost last: `"$(` runs
    /// a command in a text.
    open: Vec<(char, usize)>,
}

impl Quotes<'_> {
    /// What is open at `to`, which is no earlier than the last one.
    fn open_at(&mut self, to: usize) -> Vec<(char, usize)> {
        let escape = if cfg!(windows) { '`' } else { '\\' };
        while self.at < to {
            let rest = &self.text[self.at..];
            let mut chars = rest.chars();
            let Some(c) = chars.next() else { break };
            let mut read = c.len_utf8();
            match (self.open.last().map(|open| open.0), c) {
                (Some('\''), '\'') | (Some('"'), '"') => {
                    self.open.pop();
                }
                (Some('\''), _) => {}
                _ if c == escape => read += chars.next().map_or(0, char::len_utf8),
                (Some('"'), '$') if rest.starts_with("$(") => {
                    self.open.push(('(', self.at + 1));
                    read += 1;
                }
                (Some('"'), _) => {}
                (_, '\'' | '"' | '(') => self.open.push((c, self.at)),
                (_, ')') => {
                    self.open.pop();
                }
                // An apostrophe in a comment is no quote.
                (_, '#') if !self.text[..self.at].ends_with(|c: char| !c.is_whitespace()) => {
                    read = rest.find('\n').unwrap_or(rest.len());
                }
                _ => {}
            }
            self.at += read;
        }
        self.open.clone()
    }
}

/// Where a command names a folder: as [`TEMP_DIR`], or by a variable that may hold it.
struct Named<'a> {
    before: &'a str,
    rest: &'a str,
    variable: bool,
    /// What [`Quotes`] has open there.
    open: Vec<(char, usize)>,
}

fn is_quote(c: char) -> bool {
    matches!(c, '\'' | '"')
}

/// What ends a word that has no quotes. A comma does in PowerShell only, which makes a list of it:
/// in a POSIX shell it is part of the name.
fn ends_word(c: char) -> bool {
    c.is_whitespace() || ";|&<>".contains(c) || (cfg!(windows) && c == ',')
}

/// What ends a name that has no quotes.
fn delimits(c: char) -> bool {
    ends_word(c) || "'\"`(){}".contains(c)
}

/// Each folder that the command `text` may name, in turn.
fn named_folders(text: &str) -> Vec<Named<'_>> {
    let temps = text
        .match_indices(TEMP_DIR)
        .map(|(at, name)| (at, at + name.len(), false));
    let variables = ANY_VARIABLE.captures_iter(text).map(|found| {
        let start = found.get(1).map_or(0, |before| before.end());
        let end = found.get(0).map_or(start, |whole| whole.end());
        (start, end, true)
    });
    let mut spans: Vec<_> = temps.chain(variables).collect();
    spans.sort_unstable();
    let mut quotes = Quotes {
        text,
        at: 0,
        open: Vec::new(),
    };
    spans
        .into_iter()
        .map(|(start, end, variable)| Named {
            before: &text[..start],
            rest: &text[end..],
            variable,
            open: quotes.open_at(start),
        })
        .collect()
}

/// `text` without the names that follow the folders `named` in it, which only say what is in them:
/// `dirname` in `.proofkin-tmp/dirname.txt` computes nothing. Not where a command's name is, which
/// may be a program in a folder: `$bin/dirname`.
fn without_names(text: &str, named: &[Named<'_>]) -> String {
    let (mut kept, mut from) = (String::new(), 0);
    for folder in named {
        let at = text.len() - folder.rest.len();
        let before = folder.before.trim_end_matches(is_quote);
        let before = before.trim_end_matches([' ', '\t']);
        // PowerShell runs what is in quotes only after a `&`: else it is a text, as in `('x')`.
        let runs = if cfg!(windows) && folder.before.ends_with(is_quote) {
            before.ends_with('&')
        } else {
            before.is_empty() || before.ends_with([';', '|', '&', '(', '{', '\r', '\n', '`'])
        };
        if at < from || runs || !folder.rest.starts_with(slash) {
            continue;
        }
        // A quote that opens right before the folder holds one path, blanks and all.
        let quote = folder.open.last().map(|open| open.0);
        let quote = quote.filter(|&c| is_quote(c));
        let whole = quote.filter(|&c| folder.before.ends_with(c));
        let ends = |c: char| matches!(c, '$' | '`') || whole.map_or(delimits(c), |it| it == c);
        kept += &text[from..at];
        from = at + folder.rest.find(ends).unwrap_or(folder.rest.len());
    }
    kept + &text[from..]
}

impl Named<'_> {
    /// Whether what follows the folder is only names in it up to the end of the word: no variable,
    /// no text put after it, in quotes or not, and no name that may be `.` or `..`.
    fn ends_plainly(&self) -> bool {
        let quoted = |open: &[(char, usize)]| open.last().is_some_and(|open| is_quote(open.0));
        let (names, after) = self
            .rest
            .split_at(self.rest.find(delimits).unwrap_or(self.rest.len()));
        let steps = |name: &str| {
            name == "."
                || name.ends_with("..")
                || (name.starts_with('.') && name.contains(['*', '?', '[']))
        };
        // A property of the value, in PowerShell: `$file.Name`.
        let property = |text: &str| {
            cfg!(windows)
                && text
                    .strip_prefix('.')
                    .is_some_and(|name| name.starts_with(|c: char| c.is_ascii_alphabetic()))
        };
        let ends = |text: &str| text.is_empty() || text.starts_with(ends_word);
        if names.contains(['$', '%']) || names.split(slash).any(steps) {
            return false;
        }
        if names.starts_with(slash) {
            let after = after.trim_start_matches(['\'', '"', ')', '}']);
            return ends(after) || property(after);
        }
        // In quotes, or after other text in its word (`--in=$d.bak`), a `.` is more of the name.
        let starts = |before: &str| {
            let word = before.rsplit(delimits).next().unwrap_or_default();
            (word.is_empty() || word.starts_with(['$', '[', '!']))
                && !before.ends_with(|c: char| c.is_alphanumeric() || "_-.)}'\"".contains(c))
        };
        if !(names.is_empty() || (property(names) && starts(self.before) && !quoted(&self.open))) {
            return false;
        }
        let (mut open, mut closed) = (self.open.clone(), None);
        // A word with quotes of its own in a command that is in quotes: `bash -c "ls '$d'"`.
        let own = self.before.chars().next_back().filter(|&c| is_quote(c));
        let inner = own
            .filter(|&c| quoted(&open) && open.last().is_some_and(|open| open.0 != c))
            .and_then(|c| after.strip_prefix(c));
        let mut after = inner.unwrap_or(after);
        while let Some(c) = after.chars().next() {
            match open.last() {
                Some(&(quote, _)) if is_quote(quote) => {
                    if c != quote {
                        break;
                    }
                    closed = open.pop();
                }
                _ if c == ')' => closed = open.pop(),
                // In a POSIX shell, one right after a name is part of it.
                _ if c == '}' && cfg!(windows) => {}
                _ => break,
            }
            after = &after[1..];
        }
        // A blank or a `;` in quotes is part of the name: `"$d notes.txt"`.
        let free = !quoted(&open);
        // `--in=$($d).bak` and `--in="$d".bak` go on with the word; `($d)` starts one of its own.
        let value = closed.is_none_or(|(c, at)| {
            let before = &self.before[..at];
            let text = before.strip_suffix('$');
            (c == '(' && text.is_none()) || starts(text.unwrap_or(before))
        });
        after.is_empty()
            || (ends(after) && (free || inner.is_some()))
            || (property(after) && free && value)
    }
}

/// What uses a path in PowerShell's own process, whose folder `cd` doesn't change: a type's method
/// (`[IO.File]::ReadAllText`, `$file::Exists`) or a new object. The name of a plain type is in the
/// first group.
static DOTNET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\[([\w.]+)\]|\]|\$\w+)\s*::|\bnew-object\b").expect("valid regex")
});

/// A type in brackets, its name in the first group: a cast to one may open a path
/// (`[IO.StreamReader]'x'`), or make a value whose methods do (`([xml]'<a/>').Load('x')`).
static TYPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([A-Za-z][\w.]*)[\[\],]").expect("valid regex"));

/// The types of .NET that take no path.
const NO_PATHS: &[&str] = &[
    "console",
    "text.encoding",
    "environment",
    "math",
    "string",
    "int",
    "int32",
    "int64",
    "long",
    "byte",
    "double",
    "decimal",
    "float",
    "single",
    "bool",
    "switch",
    "char",
    "convert",
    "datetime",
    "timespan",
    "version",
    "guid",
    "regex",
    "array",
    "hashtable",
    "ordered",
    "object",
    "psobject",
    "pscustomobject",
    "void",
];

/// Whether the PowerShell command `text` may use a path from the folder of its process ([`DOTNET`],
/// [`TYPE`]). A bracket in one of `quoted`, text that no shell runs, or right after a value, whose
/// index it holds, is no type's.
fn uses_dotnet(text: &str, quoted: &[&Range<usize>]) -> bool {
    let takes_path = |name: &str| {
        let name = name.to_lowercase();
        !NO_PATHS.contains(&name.strip_prefix("system.").unwrap_or(&name))
    };
    let is_type = |at: usize| {
        let index = text[..at].ends_with(|c: char| c.is_alphanumeric() || "_)$.".contains(c));
        // PowerShell runs what `"$([xml]$x)"` holds.
        let runs =
            |it: &Range<usize>| text[..it.start].ends_with('"') && text[it.clone()].contains("$(");
        !index && !quoted.iter().any(|it| it.contains(&at) && !runs(it))
    };
    DOTNET
        .captures_iter(text)
        .any(|found| found.get(1).is_none_or(|name| takes_path(name.as_str())))
        || TYPE.captures_iter(text).any(|found| {
            let at = found.get(0).map_or(0, |whole| whole.start());
            takes_path(&found[1]) && is_type(at)
        })
}

/// The step's own temp folder as PowerShell or `cmd` names it, once `${...}` is read as `$...`.
/// PowerShell's own `$tmp` is another variable.
static TEMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:\$env:(?:temp|tmp)|%(?:temp|tmp)%)([/\\].*)?$").expect("valid regex")
});

/// As a POSIX shell names it, by case: `$tmp` is another variable.
static POSIX_TEMP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\$(?:TMPDIR|TEMP|TMP)([/\\].*)?$").expect("valid regex"));

/// A variable or a command of its own in a name, as PowerShell and a POSIX shell write one.
static VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$[\w?$^@*#!{(-]").expect("valid regex"));

static TEMP_IN_BRACES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\$\{((?:env:)?(?:tmpdir|temp|tmp))\}([/\\"'\s;]|$)"#).expect("valid regex")
});

/// A word of a command, but for its quotes: an escaped blank goes on with it, as in
/// `` C:\Program` Files ``.
static RUN: LazyLock<Regex> = LazyLock::new(|| {
    let escaped = if cfg!(windows) {
        r"`[^\r\n]"
    } else {
        r"\\(?s:.)"
    };
    Regex::new(&format!(r"(?:{escaped}|[^\s;|&()<>,={{}}])+")).expect("valid regex")
});

/// A character that a POSIX shell's `$'...'` names by its number: `\x2e`, `\u002e`, `\056`.
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\(?:[xuU]0*([2-7][0-9A-Fa-f])|(0?[4-7][0-7]|1[0-7]{2}))").expect("valid regex")
});

/// The text a POSIX shell may put in a variable's place: `${x:-..}`.
static DEFAULT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{[A-Za-z0-9_]+:?[-=+]([^{}]*)\}").expect("valid regex"));

/// A POSIX shell's list of names in braces, with no other in it.
static LIST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{[^{}]*,[^{}]*\}").expect("valid regex"));

/// A command that gives one of the temp folder's variables another value.
static TEMP_SET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:tmpdir|temp|tmp)\}?\s*[-+*/%?]*=|(?:^|[^$])\benv:[\\/]?(?:temp|tmp)\b|setenvironmentvariable|\b(?:unset|read)\b[^;\n]*\b(?:tmpdir|temp|tmp)\b",
    )
    .expect("valid regex")
});

/// Whether the shell command `text` may give `TEMP`, `TMP` or `TMPDIR` another value than the
/// step's own temp folder.
pub(crate) fn sets_temp(text: &str) -> bool {
    TEMP_SET.is_match(text)
}

/// What comes after the step's own temp folder in `word`, if it starts with one of its variables in
/// PowerShell (`powershell`) or a POSIX shell.
pub(super) fn in_temp(word: &str, powershell: bool) -> Option<&str> {
    let names = if powershell { &TEMP } else { &POSIX_TEMP };
    let found = names.captures(word)?;
    Some(found.get(1).map_or("", |rest| rest.as_str()))
}

/// Why no one can tell what is at a path.
#[derive(Clone)]
pub(super) enum Doubt {
    /// It is on another machine: looking there would contact it.
    Network,
    /// The lookup failed, or went on too long.
    Unknown(String),
    /// The command had [`MOST_LOOKUPS`] before it.
    TooMany,
}

/// What is known of the places a command names, so that each is looked up once, and how many were:
/// past [`MOST_LOOKUPS`] of them the check refuses the command.
#[derive(Default)]
struct Lookups {
    count: Cell<usize>,
    /// Where each place leads, and past how many links.
    walks: Seen<(Option<PathBuf>, usize)>,
    resolved: Seen<Option<PathBuf>>,
    /// The places that names with wildcards lead to.
    matches: Seen<Vec<Match>>,
    /// What each name in each folder is, in lowercase.
    lists: Seen<BTreeMap<String, Entry>>,
    /// Whether Proofkin's profiles are anywhere below a place ([`Places::below`]).
    below: Seen<bool>,
}

/// What a folder's list says of a name in it.
#[derive(Clone, Copy, PartialEq)]
enum Entry {
    Folder,
    File,
    /// It is a link, or may be one.
    Link,
}

/// A place that names with wildcards lead to, and the last name it was found by, which a link may
/// have beside its target's.
struct Match {
    place: PathBuf,
    name: String,
}

type Seen<T> = RefCell<HashMap<PathBuf, Result<Rc<T>, Doubt>>>;

impl Lookups {
    /// What `seen` has for `path`, or what `look` finds there.
    fn once<T>(
        &self,
        seen: &Seen<T>,
        path: &Path,
        look: impl FnOnce() -> Result<T, Doubt>,
    ) -> Result<Rc<T>, Doubt> {
        if let Some(found) = seen.borrow().get(path) {
            return found.clone();
        }
        if self.count.get() >= MOST_LOOKUPS {
            self.count.set(MOST_LOOKUPS + 1);
            return Err(Doubt::TooMany);
        }
        self.count.set(self.count.get() + 1);
        let found = look().map(Rc::new);
        seen.borrow_mut().insert(path.to_path_buf(), found.clone());
        found
    }

    /// Whether a place was left without a look.
    fn too_many(&self) -> bool {
        self.count.get() > MOST_LOOKUPS
    }
}

/// How a shell reads a word as a path.
enum Start<'a> {
    /// From the root of the drive of this letter.
    Drive(char),
    /// From this drive's own current folder (`C:x`).
    DriveFolder(char),
    /// From the root of the drive the command is on.
    Root,
    Here,
    /// On another machine, or a device: `\\server\share`, `\\?\C:\x`.
    Network(&'a str),
}

fn slash(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

fn wild(name: &str) -> bool {
    name.contains(['*', '?']) || (name.contains('[') && name.contains(']'))
}

/// Where a URL leads.
enum Link {
    /// To a file, its path as a shell would write it.
    File(String),
    /// To a file on another machine: `file://server/x`.
    Machine(String),
    /// To another machine by the network.
    Network,
}

/// Where `word` leads if it is a URL. A file's may have no host or this one (`file://localhost/x`,
/// `file:/x`), and characters written by their numbers (`%2e`).
fn url(word: &str) -> Option<Link> {
    static NUMBERS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:%[0-9A-Fa-f]{2})+").expect("valid regex"));
    let drive = |path: &str| {
        let path = path.as_bytes();
        path.len() > 1 && path[0].is_ascii_alphabetic() && path[1] == b':'
    };
    let read = |path: &str| {
        let decoded = NUMBERS.replace_all(path, |found: &Captures<'_>| {
            let bytes: Vec<u8> = found[0]
                .split('%')
                .filter_map(|hex| u8::from_str_radix(hex, 16).ok())
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        });
        match decoded.strip_prefix(slash).filter(|path| drive(path)) {
            Some(path) if cfg!(windows) => path.to_owned(),
            _ => decoded.into_owned(),
        }
    };
    let (scheme, rest) = word.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file") || !rest.starts_with('/') {
        let named = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
        let network = scheme.len() > 1 && scheme.chars().all(named) && rest.starts_with("//");
        return network.then_some(Link::Network);
    }
    let Some(after) = rest.strip_prefix("//") else {
        return Some(Link::File(read(rest)));
    };
    let (host, path) = after.split_at(after.find(slash).unwrap_or(after.len()));
    Some(
        if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
            Link::File(read(path))
        } else if host.starts_with('%') {
            // What `cmd` makes a path of.
            Link::File(after.to_owned())
        } else if host.starts_with(['$', '.']) || (cfg!(windows) && host.len() == 2 && drive(host))
        {
            // What the shell makes one of, and one written without its first slash.
            Link::File(read(after))
        } else {
            Link::Machine(read(rest))
        },
    )
}

/// Whether `name`, what a `\` has after it and before `next`, is an escape and not the start of a
/// folder's name (`'\U' + 'sers'`): one character that is no letter (`\.`, `\$`, `\0`), or a letter
/// that a regex (`\b`, `\d`, `\p{L}`, `\k<name>`) or a text (`\n`, `\t`) has there.
fn escapes(name: &str, next: Option<char>) -> bool {
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    !c.is_alphabetic()
        || "bBdDsSwWAzZGnrtfvae".contains(c)
        || ("pPkux".contains(c) && matches!(next, Some('{' | '<')))
}

/// Whether `word` is two or more slashes of one kind and nothing else, by which PowerShell finds
/// nothing: `\\` and `//`, but not `\` or `\/`, the drive's root.
fn names_nothing(word: &str) -> bool {
    word.len() > 1
        && ['/', '\\']
            .iter()
            .any(|one| word.chars().all(|c| c == *one))
}

/// Where the value or the word that ends at `end` of the PowerShell command `text` starts, its type,
/// indexes and methods with it: `$x.Trim()`, `[string]$x`, `(gc a.txt).Length`.
fn value_from(text: &str, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = end;
    while let Some(&last) = at.checked_sub(1).map(|before| &bytes[before]) {
        let open = match last {
            b')' => b'(',
            b']' => b'[',
            b'}' => b'{',
            b'\'' | b'"' => last,
            _ if last.is_ascii_alphanumeric() || b"_.:$@-".contains(&last) || !last.is_ascii() => {
                at -= 1;
                continue;
            }
            _ => break,
        };
        let mut inner = 0;
        let opened = bytes[..at - 1].iter().rposition(|&c| {
            let found = c == open && inner == 0;
            inner += i32::from(c == last) - i32::from(c == open);
            found
        });
        match opened {
            Some(opened) => at = opened,
            None => break,
        }
    }
    at
}

/// Whether PowerShell reads the value that ends at `end` of `text` in an expression, and not as an
/// argument of a command: `$y = $x -replace ...`, but not `rg $x -replace ...`.
fn in_expression(text: &str, mut end: usize) -> bool {
    let mut read = false;
    loop {
        let before = text[..end].trim_end_matches([' ', '\t']);
        match before.chars().next_back() {
            None | Some(';' | '\n' | '\r' | '{' | '(' | '|') => return read,
            Some('&') => return read && before.ends_with("&&"),
            Some(',' | '+') => {
                end = before.len() - 1;
                continue;
            }
            Some('=') => {
                let set = &before[..before.len() - 1];
                end = set.trim_end_matches(['+', '-', '*', '/', '%', '?']).len();
                continue;
            }
            Some(_) => {}
        }
        let from = value_from(text, before.len());
        let word = &before[from..];
        let named = |word: &str| !word.is_empty() && word.bytes().all(|c| c.is_ascii_alphabetic());
        let value = word.starts_with(['$', '\'', '"', '(', '[', '@'])
            || (!word.is_empty() && word.bytes().all(|c| c.is_ascii_digit()));
        let operator = read && word.strip_prefix('-').is_some_and(named);
        if !(value || operator) {
            return read && ["return", "in"].contains(&word.to_lowercase().as_str());
        }
        read = true;
        end = from;
    }
}

/// Whether the quoted `\` or `\\` at `span` in the PowerShell command `text` is what another text is
/// only searched, split or trimmed by, or has replaced: `$x -replace '\\', '/'`, `$x.Split('\')`. Not
/// where a command takes it: `rg x -replace '\'` and `ls a.Split('\')` look in the drive's root. What a
/// method takes may have other values before it (`$x.Replace($root + '\', '')`), and an operator's text
/// may be escaped (`$x -replace [regex]::Escape('\')`).
fn takes_apart<'a>(text: &'a str, span: &Range<usize>) -> bool {
    const ESCAPE: &str = "[regex]::escape";
    const METHODS: &[&str] = &[
        "contains",
        "endswith",
        "indexof",
        "lastindexof",
        "replace",
        "split",
        "startswith",
        "trim",
        "trimend",
        "trimstart",
    ];
    let (before, after) = (&text[..span.start], &text[span.end..]);
    let quoted = ["'", "\""].iter().find_map(|quote| {
        before
            .strip_suffix(quote)
            .filter(|_| after.starts_with(quote))
    });
    let trimmed = |it: &'a str| it.trim_end_matches([' ', '\t']);
    let Some(mut before) = quoted.map(trimmed) else {
        return false;
    };
    // Where the last name of a text starts, with the `.`, `-` or `:` before it.
    let last = |it: &str| it.rfind(|c: char| !c.is_ascii_alphanumeric());
    let operates = |it: &str| {
        last(it).is_some_and(|from| {
            patterns::OPERATORS.contains(&it[from..].to_lowercase().as_str())
                && in_expression(text, from)
        })
    };
    let added = before.ends_with('+');
    while let Some(values) = before.strip_suffix('+').map(trimmed) {
        let from = value_from(text, values.len());
        if !values[from..].starts_with(['$', '\'', '"', '(', '[']) {
            return false;
        }
        before = trimmed(&values[..from]);
    }
    let Some(call) = before.strip_suffix('(') else {
        return !added && operates(before);
    };
    let split = call.len().checked_sub(ESCAPE.len());
    if let Some((before, name)) = split.and_then(|at| call.split_at_checked(at))
        && name.eq_ignore_ascii_case(ESCAPE)
    {
        return operates(trimmed(before));
    }
    last(call).is_some_and(|from| {
        // Among a command's arguments, only a variable and what is in parentheses have methods.
        let value = &text[value_from(text, from)..from];
        let name = call[from..].to_lowercase();
        name.strip_prefix('.')
            .is_some_and(|method| METHODS.contains(&method))
            && (value.starts_with(['$', '(', '@']) || in_expression(text, from))
    })
}

/// Whether the `/` or `//` at `span` in `text`, code in a string or a script, divides two values
/// rather than names the root: `print(10 / 3)`, `x = total / n`. Not in a command of its own
/// (`ls / x`).
fn divides(text: &str, span: &Range<usize>) -> bool {
    static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?:[)\]]|(?:^|[^\w.$/\\-])[0-9][\w.]*|\breturn[ \t]+[\w$.]+",
            r"|(?:[=,+*\[]|-[ \t]|[\w=+*/,(][ \t]*\()[ \t]*[A-Za-z_$][\w$.]*)[ \t]+$",
        ))
        .expect("valid regex")
    });
    static AFTER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[ \t]+[\w($]").expect("valid regex"));
    let line = text[..span.start].rfind('\n').map_or(0, |at| at + 1);
    matches!(&text[span.clone()], "/" | "//")
        && AFTER.is_match(&text[span.end..])
        && BEFORE.is_match(&text[line..span.start])
}

/// Whether the quoted slashes at `span` of a script `text` are a text it works with, not a path:
/// what a method splits, joins or replaces by or looks for (`s.split('/')`, `'/'.join(names)`,
/// `s.replace('/', '-')`), what a value is compared with or looked for in (`c == '/'`, `'/' in s`),
/// or what comes after another text (`a + '/' + b`). Not what another function takes, which may
/// list the root (`os.listdir('/')`, `os.path.join('/', 'etc')`), nor what may start a path: a text
/// before a name (`'/' + name`, `a + '/' + 'etc'`), or one joined after an empty one
/// (`'/'.join(['', 'etc'])`).
fn separates(text: &str, span: &Range<usize>) -> bool {
    /// How much of the line before a slash is read.
    const MOST: usize = 200;
    static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
        let methods = "split|rsplit|partition|rpartition|strip|lstrip|rstrip|count|find|rfind|\
                       index|rindex|startswith|endswith|startsWith|endsWith|indexOf|lastIndexOf|\
                       includes";
        let replaced = r"\.(?:replace|replaceAll)\([^()\n]*,\s*";
        Regex::new(&format!(
            r"(?:\.(?:{methods})\(\s*|{replaced}|[=!]=\s*|\bsep\s*=\s*)$"
        ))
        .expect("valid regex")
    });
    static ADDED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[0-9A-Za-z_)\]]\s*\+\s*$").expect("valid regex"));
    static REPLACED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\.(?:replace|replaceAll)\(\s*$").expect("valid regex"));
    static JOINED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\.join\(\s*$").expect("valid regex"));
    // What moves a file or puts a path together, and a text or a list that is written out there:
    // `'a'.replace('a', '/')`, `['', 'etc'].join('/')`.
    static PATHS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?i)(?:(?:\bos|['"])\.replace(?:all)?\([^()\n]*|(?:path|posix|win32|file)\.join\(\s*"#,
            r#"|\[\s*(?:''|"")\s*,[^\[\]\n]*\]\s*\.join\(\s*)$"#,
        ))
        .expect("valid regex")
    });
    static AFTER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[ \t]*[=!]=|[ \t]+(?:not[ \t]+)?in\b|\.join\()").expect("valid regex")
    });
    static TEXT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^\+[ \t]*['"]"#).expect("valid regex"));
    static ROOTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^\.join\(\s*[\[(]*\s*(?:''|"")\s*,"#).expect("valid regex"));
    let (before, after) = (&text[..span.start], &text[span.end..]);
    let quoted = ["'", "\""]
        .iter()
        .find_map(|quote| before.strip_suffix(quote).zip(after.strip_prefix(quote)));
    let Some((before, after)) = quoted else {
        return false;
    };
    let from = before
        .char_indices()
        .rev()
        .take(MOST)
        .take_while(|&(_, c)| c != '\n')
        .last()
        .map_or(before.len(), |(at, _)| at);
    let before = &before[from..];
    let next = after.trim_start_matches([' ', '\t']);
    !PATHS.is_match(before)
        && !ROOTED.is_match(after)
        && (BEFORE.is_match(before)
            || (ADDED.is_match(before) && !TEXT.is_match(next))
            || (REPLACED.is_match(before) && next.starts_with(','))
            || (JOINED.is_match(before) && next.starts_with(')'))
            || AFTER.is_match(after))
}

/// Whether arithmetic in the POSIX shell command `text` may set the variable `name`:
/// `(( x = 0 ))`, `$((x++))`.
fn calculates(text: &str, name: &str) -> bool {
    // Where a shell may read arithmetic: also `$[x++]`, `${a[x++]}` and `[[ x++ -eq 0 ]]`.
    static ARITHMETIC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\(\(|\$\[|\[\[|\$\{|\w\[").expect("valid regex"));
    ARITHMETIC.is_match(text) && {
        let name = regex::escape(name);
        let sets = Regex::new(&format!(
            concat!(
                r"(?:^|[^\w$]){name}(?:\[[^\]]*\])?",
                r"(?:\s*(?:\+\+|--|(?:[-+*/%&^|]|<<|>>)=)|\s+=(?:[^=]|$))",
                r"|(?:\+\+|--)\s*{name}\b",
            ),
            name = name
        ));
        sets.expect("valid regex").is_match(text)
    }
}

/// The text that the shell command `text`, PowerShell's (`ps`) or a POSIX shell's, gives the
/// variable `name`, if it does so once, as it is written there, and nothing else in the command
/// may change it. Whether that runs before a word is for [`Scan`].
fn literal_value<'t>(text: &'t str, name: &str, ps: bool) -> Option<&'t str> {
    // What may change any variable: code from elsewhere, and in PowerShell a function's own ones.
    static CHANGES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:eval|source|trap|alias|IFS)\b|(?:^|[;\n&|({])\s*\.\s")
            .expect("valid regex")
    });
    static PS_CHANGES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:param|function|filter|import-module|ipmo)\b|variable|\[ref\]|<#|--%",
            r"|(?:^|[;\n&|({])\s*\.\s",
        ))
        .expect("valid regex")
    });
    static VALUE: LazyLock<Regex> = LazyLock::new(|| {
        let value = "[0-9A-Za-z_./-]+";
        Regex::new(&format!(
            r#"^(?:'({value})'|"({value})"|({value}))[ \t]*(?:[;\n]|&&|$)"#
        ))
        .expect("valid regex")
    });
    static PS_VALUE: LazyLock<Regex> = LazyLock::new(|| {
        let value = r"(?:[A-Za-z]:)?[0-9A-Za-z_./\\ -]+";
        Regex::new(&format!(
            r#"^[ \t]*(?:'({value})'|"({value})")[ \t]*(?:[;\r\n]|&&|$)"#
        ))
        .expect("valid regex")
    });
    let changes = if ps { &PS_CHANGES } else { &CHANGES };
    if changes.is_match(text) || text.contains(patterns::CURLY_QUOTES) {
        return None;
    }
    // A line that goes on in the next one may part a name from what sets it, or cut it in two.
    let goes_on = if ps {
        ["`\n", "`\r\n"]
    } else {
        ["\\\n", "\\\r\n"]
    };
    if goes_on.iter().any(|it| text.contains(it)) || (!ps && calculates(text, name)) {
        return None;
    }
    let escaped = regex::escape(name);
    let (case, sets) = match ps {
        // Also as one of several (`$x, $y = ...`), in a scope (`$script:x = ...`), by a loop
        // (`$x in`, `$x++`), and by a command that names it (`sv x ..`, `-OutVariable +x`).
        true => (
            "(?i)",
            vec![
                format!(r"(?:--|\+\+)\$\{{?{escaped}\b"),
                format!(r"\$\{{?(?:\w+:)?{escaped}\}}?[\s)\]]*(?:[-+*/%?]*=|,|--|\+\+|in\b)"),
                format!(r"\b(?:sv|nv|gv|clv|rv|si|set)\b[^;\n]*[^\w$]{escaped}\b"),
                format!(r#"-\w*v\w*[ \t:]+['"]?\+?{escaped}\b"#),
            ],
        ),
        // Also where it has no value (`${x:=...}`), and by a command that names it (`read x`).
        false => {
            let setters = "for|select|read|mapfile|readarray|unset|declare|typeset|local|readonly|\
                           let|getopts|coproc|printf|wait";
            (
                "",
                vec![
                    format!(r"\$\{{{escaped}:?="),
                    format!(r"\b{escaped}(?:\[[^\]]*\])?\+?="),
                    format!(r"\b(?:{setters})\b[^;\n]*[^\w$]{escaped}\b"),
                ],
            )
        }
    };
    let sets = Regex::new(&format!("{case}(?:{})", sets.join("|"))).expect("valid regex");
    let mut found = sets.find_iter(text);
    let (Some(only), None) = (found.next(), found.next()) else {
        return None;
    };
    let named = only.as_str().strip_suffix('=')?;
    let (named, value) = match ps {
        true => {
            let named = named.trim_end_matches([' ', '\t']).strip_prefix('$')?;
            (named.eq_ignore_ascii_case(name), &PS_VALUE)
        }
        false => (named == name, &VALUE),
    };
    // A type before it may make another value of the text: `[int]$x = '007'`.
    let before = text[..only.start()].trim_end();
    let typed = before.ends_with(']') && !before.to_lowercase().ends_with("[string]");
    if typed || !named {
        return None;
    }
    let found = value.captures(&text[only.end()..])?;
    Some(found.iter().skip(1).flatten().next()?.as_str())
}

/// Whether the shell command `text`, PowerShell's (`ps`) or a POSIX shell's, may give the variable
/// `name` (`x`, `env:x`) no value: it unsets it, or sets it to an empty text or to that of other
/// variables (`x=`, `$x = $y`), none of which has one there as `has` says of its name and place.
/// `strict`: also to a part of another's that may be empty (`${y%/*}`, `$@`, `$y.z`, `$args[0]`), or
/// to what a command prints ([`before_output`]).
fn emptied(
    text: &str,
    name: &str,
    ps: bool,
    strict: bool,
    has: &dyn Fn(&str, usize) -> bool,
) -> bool {
    static VALUES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$([\w:]+)|\$\{(\w+)\}").expect("valid regex"));
    static WORKING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$(?:PWD\b|\{PWD\})").expect("valid regex"));
    static PARTS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\$\{[^{}]*\}|\$[@*!-]|\$[\w:]+(?:\.\w+|\[[^\]]*\])*").expect("valid regex")
    });
    // All of another's value, the text it gets where that has none (`${y:-build}`), and a number.
    static WHOLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\$(?:[\w:]+|\{\w+\}|\{\w+:[-=?][^$]+\}|\{#\w+\})$").expect("valid regex")
    });
    // What clears or removes a variable of PowerShell's may name it by a pattern (`clv *`).
    static CLEARS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:(?:clear|remove)-variable|clv|rv)\b|(?:^|[^\w${])(?:variable|(env)):")
            .expect("valid regex")
    });
    let environment = name.to_lowercase().starts_with("env:");
    let clears = |it: Captures<'_>| environment || it.get(1).is_none();
    if ps && CLEARS.captures_iter(text).any(clears) {
        return true;
    }
    let case = if ps { "(?i)" } else { "" };
    let regex = |pattern: String| Regex::new(&format!("{case}{pattern}")).expect("valid regex");
    // What names the working folder's variable beside a `read` rarely sets it: `read x < $PWD/y`.
    let unsets = match name {
        "PWD" => r"unset(?:[ \t]+-?\w+)*[ \t]+",
        _ => r"(?:unset|read)\b[^;\n]*\b",
    };
    let name = regex::escape(name);
    if regex(format!(r"\b{unsets}{name}\b")).is_match(text) {
        return true;
    }
    // What a command that is given the variable's name sets it to may be empty.
    let gives = match ps {
        true => format!(
            concat!(
                r"\b(?:set-variable|new-variable|sv|nv|set)[ \t](?:[^;\n]*[^\w${{])?{name}\b",
                r"|-(?:(?:out|error|warning|information|pipeline|session)v\w*|[oewip]v)",
                r#"[ \t:]+['"]?\+?{name}\b"#,
            ),
            name = name
        ),
        false => format!(
            concat!(
                r#"\bprintf[ \t]+-v[ \t]*['"]?{name}\b"#,
                r"|\b(?:mapfile|readarray)\b[^;\n]*[^\w${{]{name}\b",
            ),
            name = name
        ),
    };
    if regex(gives).is_match(text) {
        return true;
    }
    // Not with what closes the block or the list that it is in: `param($x = $y)`.
    let sets = regex(match ps {
        true => format!(r"\${name}[ \t]*=[ \t]*((?:\$\{{\w+\}}|[^\s;|&),}}])*)"),
        false => format!(r"(?:^|[^\w$]){name}=([^\s;|&)]*)"),
    });
    sets.captures_iter(text).any(|found| {
        let value = found.get(1).expect("a group that always matches");
        let sure = match strict {
            true => before_output(text, value.range(), ps),
            false => value.as_str(),
        };
        let bare = sure.replace(['\'', '"'], "");
        let mut bare = WORKING.replace_all(&bare, "/").into_owned();
        if strict {
            let whole = |part: &Captures<'_>| match WHOLE.is_match(&part[0]) {
                true => part[0].to_owned(),
                false => String::new(),
            };
            bare = PARTS.replace_all(&bare, whole).into_owned();
        }
        VALUES.replace_all(&bare, "").is_empty()
            && !VALUES.captures_iter(&bare).any(|from| {
                let from = from.get(1).or(from.get(2)).map_or("", |it| it.as_str());
                has(from, value.start())
            })
    })
}

/// The start of a variable's value, at `value` in the shell command `text`, up to what a command
/// prints there, which may be nothing: `$(x)`, or PowerShell's `gc x`. All of it where that is
/// surely something, as a new temp folder is.
fn before_output(text: &str, value: Range<usize>, ps: bool) -> &str {
    static PRINTS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^"?(?:\$\(|`)(?:mktemp(?:[ \t]+-d)?|pwd(?:[ \t]+-P)?)[)`]"#)
            .expect("valid regex")
    });
    let found = &text[value.clone()];
    if ps {
        let text = found.starts_with(|c: char| "'\"$".contains(c) || c.is_ascii_digit());
        let end = found.find('(').unwrap_or(found.len());
        return match text {
            true => found[..end].trim_end_matches('$'),
            false => "",
        };
    }
    let outputs = [found.find("$("), found.find('`')];
    let Some(end) = outputs.into_iter().flatten().min() else {
        return found;
    };
    let other = || patterns::DEFINES.is_match(text) || sets_temp(text);
    if PRINTS.is_match(&text[value.start..]) && !other() {
        return found;
    }
    let sure = &found[..end];
    // Where it is another's default: `${x:-$(y)}`.
    match sure.rfind("${") {
        Some(open) if !sure[open..].contains('}') => &sure[..open],
        _ => sure,
    }
}

/// Whether the POSIX shell command `text` may change the shell's arguments (`$1`), and so leave
/// one without a value: `shift`, `set --`, but not `set -e`.
fn gives_arguments(text: &str) -> bool {
    static GIVES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bshift\b|\bset[ \t]+(?:[^-+\s]|[^;&|\n]*--(?:[\s;&|]|$))")
            .expect("valid regex")
    });
    GIVES.is_match(text)
}

/// What closes the POSIX shell's compound command that `word` opens.
fn closer(word: &str) -> Option<&'static str> {
    match word {
        "if" => Some("fi"),
        "while" | "until" | "for" | "select" => Some("done"),
        "case" => Some("esac"),
        _ => None,
    }
}

/// The commands that set the variables they are given.
const DECLARERS: &[&str] = &["export", "local", "declare", "readonly", "typeset"];

/// A block's list of commands so far.
#[derive(Default)]
struct List {
    /// Whether a command that surely ran sets the variable, or one that did if the next one runs.
    ran: bool,
    chained: bool,
    /// Whether what comes may be skipped, also after a command that ran.
    skipped: bool,
    either: bool,
    /// Whether the next command is skipped only where the variable has a value: `[ -n "$x" ] ||`.
    tested: bool,
}

/// The branches of an `if`, a `case` or a `switch` so far.
#[derive(Clone, Copy)]
struct Branches {
    /// Whether each of them gives the variable a value, and whether one of them surely runs:
    /// `else`, `*)` or `default`.
    all: bool,
    other: bool,
    /// Whether one of a `case` has begun that no `;;` has ended.
    open: bool,
}

impl Default for Branches {
    fn default() -> Self {
        Self {
            all: true,
            other: false,
            open: false,
        }
    }
}

impl Branches {
    fn given(self) -> bool {
        self.all && self.other
    }
}

/// A statement so far, and the kind of word it is in.
#[derive(Default)]
struct Statement {
    begun: bool,
    /// Whether it has more than assignments, and is one of [`DECLARERS`].
    runs: bool,
    declares: bool,
    /// Whether it sets the variable, or a compound command in it does whichever branch runs.
    sets: bool,
    given: bool,
    /// Whether it takes a pipe, and has a redirection's target next.
    piped: bool,
    target: bool,
    word: Option<Word>,
    /// The branches of PowerShell's `if` in it, and where what follows its last block starts.
    branches: Option<Branches>,
    after: usize,
}

#[derive(PartialEq)]
enum Word {
    /// An assignment's value: the variable's own, or another's.
    Own,
    Other,
    /// A command's, or a redirection's target.
    Plain,
}

/// What a block of PowerShell's is.
#[derive(Clone, Copy, Default, PartialEq)]
enum Kind {
    #[default]
    Plain,
    /// What an `if` or a `switch` runs in one case.
    Branch,
    Switch,
    /// A `param(...)`.
    Parameters,
}

/// A block of a command, or all of it.
#[derive(Default)]
struct Block {
    closer: Option<&'static str>,
    kind: Kind,
    /// Whether the variable surely has a value where it starts, and after its lists so far.
    entry: bool,
    sure: bool,
    /// Whether the loop it is, or the next block in it, gives the variable a value.
    loops: bool,
    list: List,
    statement: Statement,
    /// Its branches, if it is a POSIX shell's `if` or `case`, or a `switch`.
    branches: Branches,
    /// Where the statement starts.
    from: usize,
}

/// A shell command as [`Scan`] reads it.
#[derive(Clone)]
struct Command<'a> {
    text: &'a str,
    ps: bool,
    /// Whether a shell may run its quoted text.
    runs_text: bool,
    /// Its here-strings and here-documents ([`bodies`]).
    bodies: Rc<[(Range<usize>, bool)]>,
    /// Past the first thing in PowerShell after which no quote is sure: a curly one, or `--%`.
    unsure: Option<usize>,
}

/// Where a shell command gives the variable `name` a value, read up to `i`.
struct Scan<'a> {
    command: Command<'a>,
    name: String,
    /// Where it starts to read.
    first: usize,
    /// Whether only a plain assignment counts and the variable of a loop over words, and not what
    /// the branches of an `if` and the like, a test, a parameter's default or a counter give it.
    plain: bool,
    /// The blocks that are open: the first is never closed.
    blocks: Vec<Block>,
    i: usize,
    /// Whether the lines after this one are a here-document's, and whether they start here.
    awaits: bool,
    lines: bool,
    /// Whether it may have read the command otherwise than its shell.
    lost: bool,
    /// Where the last quoted or comment text that it read starts and ends.
    piece: Option<(usize, usize)>,
    /// The last quoted text that it read as the command of a shell of its own.
    inner: Option<Box<Self>>,
}

impl<'a> Scan<'a> {
    fn new(command: Command<'a>, name: &str, first: usize, plain: bool) -> Self {
        let mut scan = Self {
            command,
            name: name.to_owned(),
            first,
            plain,
            blocks: Vec::new(),
            i: first,
            awaits: false,
            lines: false,
            lost: false,
            piece: None,
            inner: None,
        };
        scan.restart();
        scan
    }

    fn restart(&mut self) {
        self.i = self.first;
        self.blocks = vec![Block {
            from: self.first,
            ..Block::default()
        }];
        (self.awaits, self.lines, self.lost) = (false, false, false);
    }

    /// Whether the command surely gives the variable a value before `at`, and in the same shell: by an
    /// assignment that nothing skips and no block holds that ends before `at` (`x=build; `,
    /// `a && x=build && `), by one in each branch of an `if`, a `case` or a `switch`, or as the variable
    /// of the loop that `at` is in. False where this may read the command otherwise than its shell. Text
    /// that another shell may run knows only what is set there. Each call goes on from where the one
    /// before it stopped, so that a command with many words is read once.
    fn set_at(&mut self, at: usize) -> bool {
        if self.command.unsure.is_some_and(|end| end <= at) {
            return false;
        }
        if at < self.i {
            self.restart();
        }
        while (self.i < at || self.lines) && !self.lost {
            if let Some(set) = self.read(at) {
                return set;
            }
        }
        !self.lost && self.set()
    }

    fn here(&mut self) -> &mut Block {
        self.blocks.last_mut().expect("the first block stays")
    }

    /// Whether the variable surely has a value at this point.
    fn set(&mut self) -> bool {
        let Block {
            sure,
            list,
            statement: now,
            ..
        } = self.here();
        // `x=build y=$x/z`, but not `x=build cat $x/z`.
        let before = now.sets && !now.runs && !now.declares && now.word == Some(Word::Other);
        *sure || list.ran || list.chained || before
    }

    /// Gives up: what comes may not be what it seems.
    fn lose(&mut self) -> Option<bool> {
        self.lost = true;
        Some(false)
    }

    /// Where the piece that starts here ends, as `end` finds it, once for all of the words in it.
    fn piece(&mut self, end: impl FnOnce(&str) -> usize) -> usize {
        match self.piece {
            Some((from, to)) if from == self.i => to,
            _ => {
                let to = end(self.command.text);
                self.piece = Some((self.i, to));
                to
            }
        }
    }

    /// Whether the variable surely has a value at `at` in the text from `from` on, which a shell of
    /// its own reads.
    fn inner(&mut self, from: usize, at: usize) -> bool {
        if self.inner.as_ref().is_none_or(|it| it.first != from) {
            let inner = Scan::new(self.command.clone(), &self.name, from, self.plain);
            self.inner = Some(Box::new(inner));
        }
        self.inner.as_mut().is_some_and(|it| it.set_at(at))
    }

    fn open(&mut self, closer: &'static str, kind: Kind, loops: bool) {
        let set = self.set() || loops;
        self.blocks.push(Block {
            closer: Some(closer),
            kind,
            entry: set,
            sure: set,
            from: self.i,
            ..Block::default()
        });
    }

    /// Ends the block that the `)` or `}` here closes.
    fn close(&mut self) {
        // What comes last in it needs no separator.
        self.end("");
        let set = self.set();
        let block = self.blocks.pop().expect("a block is open");
        self.i += 1;
        let (i, plain) = (self.i, self.plain);
        let here = self.here();
        if block.closer == Some("}") {
            here.statement.after = i;
        }
        match (block.kind, &mut here.statement.branches) {
            (Kind::Plain, _) => {}
            (Kind::Parameters, _) => here.sure |= set && !plain,
            (Kind::Switch, _) => here.statement.given |= block.branches.given(),
            (Kind::Branch, _) if here.kind == Kind::Switch => here.branches.all &= set,
            (Kind::Branch, Some(branches)) => {
                branches.all &= set;
                here.statement.given |= branches.given();
            }
            (Kind::Branch, None) => {}
        }
    }

    /// Whether PowerShell's `break` or `continue` is here, first in its statement.
    fn leaves(&mut self) -> bool {
        static LEAVES: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^(?:break|continue)\b").expect("valid regex"));
        let (text, i) = (self.command.text, self.i);
        let here = self.here();
        let from = here.from.max(here.statement.after);
        text[from..i].trim().is_empty() && LEAVES.is_match(&text[i..])
    }

    /// Ends the branch that PowerShell's `break` or `continue` here leaves: no later one in it sets
    /// the variable.
    fn leave(&mut self) {
        let set = self.set();
        for block in self.blocks.iter_mut().filter(|it| it.kind == Kind::Switch) {
            block.branches.all &= set;
        }
    }

    /// Starts another branch of the block: what the one before it set may not be.
    fn branch(&mut self) {
        let here = self.here();
        here.sure = here.entry;
        here.list = List::default();
        here.statement = Statement::default();
    }

    /// Ends a branch of a POSIX shell's `if` or `case`.
    fn end_branch(&mut self) {
        let set = self.set();
        let branches = &mut self.here().branches;
        branches.all &= set;
        branches.open = false;
    }

    /// Starts the branch of a `case` whose pattern's `)` is right before here.
    fn pattern(&mut self) {
        let from = self.here().from;
        let pattern = self.command.text[from..self.i - 1].trim_end();
        let any = pattern.strip_suffix('*').is_some_and(|before| {
            before.is_empty() || before.ends_with(|c: char| c.is_whitespace() || "(|".contains(c))
        });
        let branches = &mut self.here().branches;
        // The one before it may go on here (`;&`).
        branches.all &= !branches.open;
        branches.other |= any;
        branches.open = true;
        self.branch();
    }

    fn end_word(&mut self) {
        let now = &mut self.here().statement;
        now.sets |= now.word.take() == Some(Word::Own);
    }

    fn open_word(&mut self) {
        let ps = self.command.ps;
        let now = &mut self.here().statement;
        now.begun = true;
        if ps || now.word.is_some() {
            return;
        }
        now.word = Some(Word::Plain);
        now.runs |= !now.target && !now.declares;
        now.target = false;
    }

    /// Ends the statement with `separator`.
    fn end(&mut self, separator: &str) {
        self.end_word();
        let plain = self.plain;
        let tested = !plain && self.tests(separator);
        self.i += separator.len();
        let from = self.i;
        let Block {
            sure,
            list,
            statement,
            from: start,
            ..
        } = self.here();
        *start = from;
        let piped = separator == "|";
        let now = std::mem::take(statement);
        statement.piped = piped;
        let given = now.given && !plain;
        if ((now.sets && !now.runs) || given) && !now.piped && !piped {
            list.ran |= !list.skipped || list.tested;
            list.chained |= list.skipped && !list.either;
        }
        list.tested = tested && !list.skipped && !now.piped;
        match separator {
            // What comes before it may fail, also a `cd` to a folder that is there.
            "&&" => list.skipped = true,
            "||" => {
                list.skipped = true;
                list.either = true;
                list.chained = false;
            }
            "|" => {}
            _ => {
                // A list that `&` ends ran in a shell of its own.
                *sure |= list.ran && separator != "&";
                *list = List::default();
            }
        }
    }

    /// Whether the POSIX shell's statement that `separator` ends has the next one run only where the
    /// variable has no value: `[ -n "$x" ] ||`, `[ -z "$x" ] &&`.
    fn tests(&mut self, separator: &str) -> bool {
        static TEST: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"^(\[\[?|test)[ \t]+-([nz])[ \t]+("?)\$(?:(\w+)|\{(\w+)(?::?-)?\})("?)(?:[ \t]+\]\]?)?$"#,
            )
            .expect("valid regex")
        });
        let test = match separator {
            "||" => "n",
            "&&" => "z",
            _ => return false,
        };
        let from = self.here().from;
        let found = TEST.captures(self.command.text[from..self.i].trim());
        found.is_some_and(|found| {
            // Without its quotes `[ -n $x ]` holds where the variable has no value.
            let whole = &found[1] == "[[" || (!found[3].is_empty() && !found[6].is_empty());
            let name = found.get(4).or(found.get(5)).map(|it| it.as_str());
            !self.command.ps && whole && &found[2] == test && name == Some(self.name.as_str())
        })
    }

    /// Reads what is next, or says whether the variable surely has a value at `at`, if that is in it.
    fn read(&mut self, at: usize) -> Option<bool> {
        let (text, i, ps) = (self.command.text, self.i, self.command.ps);
        if self.lines {
            return self.body(i, at, 0);
        }
        let bytes = text.as_bytes();
        let c = text[i..].chars().next()?;
        let next = bytes.get(i + 1).copied();
        let last = i.checked_sub(1).map(|before| bytes[before]);
        let quote = matches!(c, '\'' | '"') || (!ps && c == '`');
        match c {
            '\n' => self.line(),
            _ if c.is_whitespace() => {
                self.end_word();
                self.i += c.len_utf8();
            }
            '#' if last.is_none_or(|c| c.is_ascii_whitespace() || b";|&(){}".contains(&c)) => {
                let line = |text: &str| text[i..].find('\n').map_or(text.len(), |end| i + end);
                let end = self.piece(line);
                if at <= end {
                    return Some(self.set());
                }
                self.i = end;
            }
            '<' if ps && next == Some(b'#') => {
                let Some(close) = text[i..].find("#>") else {
                    return self.lose();
                };
                self.i += close + 2;
                let from = self.i;
                let here = self.here();
                if !here.statement.begun {
                    here.from = from;
                }
            }
            '@' if ps && matches!(next, Some(b'\'' | b'"')) && self.opens_lines() => {
                let start = i + text[i..].find('\n')? + 1;
                return self.body(start, at, 2);
            }
            _ if quote || (c == '$' && next == Some(b'{')) => {
                let close =
                    self.piece(|text| patterns::past(text, if quote { i } else { i + 1 }, ps));
                if at >= close {
                    self.open_word();
                    self.i = close;
                } else if c == '\'' && self.command.runs_text {
                    return Some(self.inner(i + 1, at));
                } else {
                    return Some(self.set());
                }
            }
            '`' | '\\' if ps == (c == '`') => {
                if !matches!(next, Some(b'\n' | b'\r')) {
                    self.open_word();
                }
                self.i += 1 + text[i + 1..].chars().next().map_or(0, char::len_utf8);
            }
            ';' => {
                self.end(";");
                // The end of one of a `case`'s branches.
                if !ps && next == Some(b';') {
                    self.end_branch();
                    self.branch();
                }
            }
            ',' if ps && self.here().kind == Kind::Parameters => self.end(","),
            '&' if next == Some(b'&') => self.end("&&"),
            // `2>&1`, `&>x` and `|&`.
            '&' if matches!(last, Some(b'<' | b'>' | b'|')) || next == Some(b'>') => self.i += 1,
            '&' => self.end("&"),
            '|' if next == Some(b'|') => self.end("||"),
            '|' if ps || last == Some(b'>') => self.i += 1,
            '|' => self.end("|"),
            '(' => {
                let loops = ps && self.counts();
                self.here().loops |= loops;
                let kind = match ps && self.follows("param") {
                    true => Kind::Parameters,
                    false => Kind::Plain,
                };
                self.open_word();
                self.i += 1;
                self.open(")", kind, false);
            }
            ')' => match self.here().closer {
                Some(")") => self.close(),
                Some("esac") => {
                    self.i += 1;
                    self.pattern();
                }
                _ => return self.lose(),
            },
            '{' if ps || self.opens_group(last, next) => {
                self.open_word();
                self.end_word();
                let loops = std::mem::take(&mut self.here().loops);
                let kind = if ps { self.kind() } else { Kind::Plain };
                self.i += 1;
                self.open("}", kind, loops);
            }
            '}' if ps || (self.here().closer == Some("}") && !self.here().statement.begun) => {
                if self.here().closer != Some("}") {
                    return self.lose();
                }
                self.close();
            }
            '<' | '>' => {
                self.end_word();
                self.here().statement.target = true;
                let string = !ps && text[i..].starts_with("<<<");
                let document = !ps && !string && text[i..].starts_with("<<");
                self.awaits |= document;
                self.i += if string { 3 } else { 1 + usize::from(document) };
            }
            _ if ps => {
                if matches!(c, 'b' | 'B' | 'c' | 'C') && self.leaves() {
                    self.leave();
                }
                let sets = c == '$' && self.sets();
                let now = &mut self.here().statement;
                now.sets |= sets;
                now.begun = true;
                self.i += c.len_utf8();
            }
            _ => {
                let now = &self.here().statement;
                if now.word.is_none() && !now.target {
                    return self.word();
                }
                self.open_word();
                self.i += c.len_utf8();
            }
        }
        None
    }

    /// Reads the end of a line, after which a here-document may start.
    fn line(&mut self) {
        static ELSE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^\s*else(?:if)?\b").expect("valid regex"));
        let start = self.i + 1;
        let now = &self.here().statement;
        let (begun, branches) = (now.begun, now.branches.is_some());
        if begun && branches && ELSE.is_match(&self.command.text[start..]) {
            // PowerShell's `if` goes on there.
            self.i = start;
        } else if begun {
            self.end("\n");
        } else {
            self.i = start;
            self.here().from = start;
        }
        self.lines = std::mem::take(&mut self.awaits);
    }

    /// Reads the here-string or here-document whose lines start at `start`, and the `quotes` after
    /// them.
    fn body(&mut self, start: usize, at: usize, quotes: usize) -> Option<bool> {
        let found = self
            .command
            .bodies
            .iter()
            .find(|(body, _)| body.start == start);
        let Some((end, literal)) = found.map(|(body, literal)| (body.end, *literal)) else {
            return self.lose();
        };
        if at >= end {
            if quotes > 0 {
                self.open_word();
            }
            self.lines = false;
            self.i = end + quotes;
            return None;
        }
        Some(match self.command.runs_text && literal {
            true => self.inner(start, at),
            false => self.set(),
        })
    }

    /// Whether the quote after an `@` opens a here-string: nothing else is on its line.
    fn opens_lines(&self) -> bool {
        let line = self.command.text[self.i + 2..].split_once('\n');
        line.is_some_and(|(rest, _)| {
            let rest = rest.strip_suffix('\r').unwrap_or(rest);
            rest.chars().all(|c| matches!(c, ' ' | '\t'))
        })
    }

    /// Whether a POSIX shell's `{`, between `last` and `next`, opens a group of commands.
    fn opens_group(&mut self, last: Option<u8>, next: Option<u8>) -> bool {
        (self.here().statement.word.is_none() || last == Some(b')'))
            && next.is_none_or(|c| c.is_ascii_whitespace())
    }

    /// Whether `word` comes right before here in its statement.
    fn follows(&mut self, word: &str) -> bool {
        let from = self.here().from;
        let before = self.command.text[from..self.i].trim_end();
        before.len().checked_sub(word.len()).is_some_and(|at| {
            let same = |it: &str| it.eq_ignore_ascii_case(word);
            before.get(at..).is_some_and(same)
                && !before[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
        })
    }

    /// Whether the parenthesis here has PowerShell's `foreach` or `for` give the variable its
    /// values: `foreach ($x in ...)`, `for ($x=0; ...)`.
    fn counts(&mut self) -> bool {
        static VALUES: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)^\(\s*\$([\w:]+)\s*(in\b|=\s*[0-9])").expect("valid regex")
        });
        let Some(found) = VALUES.captures(&self.command.text[self.i..]) else {
            return false;
        };
        let counter = found[2].starts_with('=');
        found[1].eq_ignore_ascii_case(&self.name)
            && !(counter && self.plain)
            && self.follows(if counter { "for" } else { "foreach" })
    }

    /// What PowerShell's block that starts here is, by what comes before it in its statement: one
    /// of an `if`'s or a `switch`'s, or the `switch` itself. One on what may be an empty list runs
    /// no branch, `default` neither.
    fn kind(&mut self) -> Kind {
        static SWITCH: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"(?i)^switch\s*(?:-(?:regex|wildcard|exact|casesensitive)\s+)*",
                r#"\(\s*(?:'[^']*'|"[^"`]*"|[0-9]+|\$env:\w+)\s*\)$"#,
            ))
            .expect("valid regex")
        });
        let (text, i) = (self.command.text, self.i);
        let here = self.here();
        let first = here.statement.after <= here.from;
        let head = text[here.from.max(here.statement.after)..i].trim();
        if here.kind == Kind::Switch {
            here.branches.other |= head.eq_ignore_ascii_case("default");
            return Kind::Branch;
        }
        let word = head.split(|c: char| !c.is_ascii_alphanumeric()).next();
        let word = word.unwrap_or_default().to_lowercase();
        let condition = head.ends_with(')');
        match (word.as_str(), &mut here.statement.branches) {
            ("switch", _) if first && SWITCH.is_match(head) => Kind::Switch,
            ("if", branches) if first && condition => {
                *branches = Some(Branches::default());
                Kind::Branch
            }
            ("elseif", Some(_)) if condition => Kind::Branch,
            ("else", Some(branches)) if head.len() == word.len() => {
                branches.other = true;
                Kind::Branch
            }
            (_, branches) => {
                *branches = None;
                Kind::Plain
            }
        }
    }

    /// Whether the `$` here starts PowerShell's assignment of the variable: first in its statement,
    /// but for a type and other variables that it sets (`[string]$x = `).
    fn sets(&mut self) -> bool {
        static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:\s|\[[\w.\[\]]+\]|\$[\w:]+\s*=)*$").expect("valid regex")
        });
        let rest = &self.command.text[self.i + 1..];
        let named = rest
            .get(..self.name.len())
            .is_some_and(|name| name.eq_ignore_ascii_case(&self.name));
        named && {
            let rest = rest[self.name.len()..].trim_start_matches([' ', '\t']);
            rest.starts_with('=')
                && !rest.starts_with("==")
                && BEFORE.is_match(&self.command.text[self.here().from..self.i])
        }
    }

    /// Reads the start of a POSIX shell's word: one of its own, or an assignment.
    fn word(&mut self) -> Option<bool> {
        // `for x in a b`, and `for ((x=0; x<3; x++))`, whose variable always has a number.
        static LOOP: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^(?:for|select)[ \t]+(?:(\w+)\s+in\b",
                r"|\(\([ \t]*(\w+)[ \t]*=[ \t]*[0-9][^()\n]*\)\))",
            ))
            .expect("valid regex")
        });
        static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*(?:\[[^\]]*\])?\+?=").expect("valid regex")
        });
        let rest = &self.command.text[self.i..];
        let ends = |c: char| c.is_whitespace() || ";|&()<>".contains(c);
        let (word, after) = rest.split_at(rest.find(ends).unwrap_or(rest.len()));
        let own = word == "!" || word.bytes().all(|c| c.is_ascii_lowercase());
        let now = &self.here().statement;
        if now.begun || !own {
            let assignment = ASSIGNMENT.find(word).filter(|_| !now.runs);
            if let Some(assignment) = assignment.map(|it| it.as_str()) {
                let own = assignment.strip_suffix('=') == Some(self.name.as_str());
                let now = &mut self.here().statement;
                now.begun = true;
                now.word = Some(if own { Word::Own } else { Word::Other });
                self.i += assignment.len();
            } else if word.bytes().all(|c| c.is_ascii_digit()) && after.starts_with(['<', '>']) {
                self.i += word.len();
            } else {
                self.open_word();
                self.i += word.chars().next().map_or(1, char::len_utf8);
            }
            return None;
        }
        if let Some(closer) = closer(word) {
            self.open_word();
            self.end_word();
            let each = LOOP.captures(rest);
            self.i += each.as_ref().map_or(word.len(), |it| it[0].len());
            self.open(closer, Kind::Plain, false);
            let counter = |it: &Captures<'a>| it.get(2).filter(|_| !self.plain);
            let named = each.and_then(|it| it.get(1).or(counter(&it)));
            let loops = named.is_some_and(|it| it.as_str() == self.name);
            let here = self.here();
            here.loops = loops;
            // Its words name no command.
            here.statement.begun = ["for", "select", "case"].contains(&word);
            here.statement.runs = here.statement.begun;
            return None;
        }
        self.i += word.len();
        match word {
            "fi" | "done" | "esac" => {
                if self.here().closer != Some(word) {
                    return self.lose();
                }
                if word == "fi" || self.here().branches.open {
                    self.end_branch();
                }
                let given = word != "done" && self.here().branches.given();
                self.blocks.pop();
                self.here().statement.given |= given;
            }
            "else" | "elif" => {
                self.end_branch();
                self.here().branches.other |= word == "else";
                self.branch();
            }
            "do" => {
                let here = self.here();
                here.sure |= here.loops;
            }
            "then" | "time" | "!" => {}
            _ => {
                let now = &mut self.here().statement;
                now.begun = true;
                now.declares = DECLARERS.contains(&word);
                now.runs = !now.declares;
                now.word = (!now.declares).then_some(Word::Plain);
            }
        }
        None
    }
}

/// `word` as a path: where it starts, and the text of its names.
fn start(word: &str) -> (Start<'_>, &str) {
    if !cfg!(windows) {
        // Bash's own names for a connection to another machine.
        let machine = ["/dev/tcp/", "/dev/udp/"]
            .iter()
            .find_map(|name| word.strip_prefix(name));
        return match machine {
            Some(rest) => (Start::Network(rest), rest),
            None if word.starts_with('/') => (Start::Root, word),
            None => (Start::Here, word),
        };
    }
    let bytes = word.as_bytes();
    if bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = bytes[0].to_ascii_uppercase() as char;
        let rest = &word[2..];
        return match rest.starts_with(slash) {
            true => (Start::Drive(drive), rest),
            false => (Start::DriveFolder(drive), rest),
        };
    }
    let rest = word.trim_start_matches(slash);
    match word.len() - rest.len() {
        0 => (Start::Here, word),
        1 => (Start::Root, word),
        _ if names_share(rest) => (Start::Network(rest), rest),
        // `///`, `//!`, or a regex's `\\target\\`.
        _ => (Start::Root, word),
    }
}

/// Whether `rest`, what follows the slashes that a word of Windows starts with, has another
/// machine's name and that of a share on it, or leads to a device (`\\?\`).
fn names_share(rest: &str) -> bool {
    rest.split_once(slash)
        .is_some_and(|(host, share)| ["?", "."].contains(&host) || !share.chars().all(slash))
}

/// The names of `path` from `from`, with `.` and `..` taken out: the folder above a root is the
/// root. A name is as Windows reads it: without a stream (`x:y`) or dots at its end.
fn names(from: Vec<String>, path: &str) -> Vec<String> {
    let mut names = from;
    for name in path.split(slash) {
        match name {
            "" | "." => {}
            ".." => {
                names.pop();
            }
            name if cfg!(windows) => {
                let name = name.split(':').next().unwrap_or_default();
                let name = name.trim_end_matches(['.', ' ']);
                if !name.is_empty() {
                    names.push(name.to_owned());
                }
            }
            name => names.push(name.to_owned()),
        }
    }
    names
}

/// Whether no file can have the name `name`, so that nothing is there without a look.
fn no_name(name: &str) -> bool {
    let device = || {
        let stem = name.split('.').next().unwrap_or_default().to_lowercase();
        let port = stem.trim_end_matches(|c: char| c.is_ascii_digit());
        DEVICES.contains(&stem.as_str()) || (PORTS.contains(&port) && stem.len() == port.len() + 1)
    };
    name.len() > 255
        || name.contains('\0')
        || (cfg!(windows)
            && (name.contains(['<', '>', '"', '|', '*', '?', ':'])
                || name.chars().any(|c| c.is_ascii_control())
                || device()))
}

/// Whether the names of `path` lead out of the folder it counts from.
fn leaves_its_folder(path: &str) -> bool {
    let mut depth = 0;
    path.split(slash).any(|name| {
        depth += match name {
            "" | "." => 0,
            ".." => -1,
            _ => 1,
        };
        depth < 0
    })
}

/// The root of `path`'s drive, or of the share it is on.
fn root_of(path: &Path) -> PathBuf {
    path.ancestors().last().unwrap_or(path).to_path_buf()
}

/// Whether looking on the drive of `root` stays on this machine: `None` if there is no such drive.
#[cfg(windows)]
fn local(root: &Path) -> Option<bool> {
    use std::os::windows::ffi::OsStrExt;

    const NO_ROOT: u32 = 1;
    const REMOTE: u32 = 4;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` ends with a NUL and outlives the call, which only reads it.
    match unsafe { GetDriveTypeW(wide.as_ptr()) } {
        NO_ROOT => None,
        kind => Some(kind != REMOTE),
    }
}

#[cfg(not(windows))]
fn local(_root: &Path) -> Option<bool> {
    Some(true)
}

/// What `name` in the folder `dir` is, links followed one by one, so that one that leads to
/// another machine is seen before anything contacts it. `None` if nothing is there.
fn step(dir: &Path, name: &str, links: &mut usize) -> Result<Option<PathBuf>, Doubt> {
    if no_name(name) {
        return Ok(None);
    }
    let path = dir.join(name);
    if !super::may_look(&path) {
        return Err(Doubt::Network);
    }
    let unknown = |error: std::io::Error| Doubt::Unknown(error.to_string());
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if nothing(&error) => return Ok(None),
        Err(error) => return Err(unknown(error)),
    };
    if !meta.file_type().is_symlink() {
        return Ok(Some(path));
    }
    *links += 1;
    if *links > MOST_LINKS {
        return Err(Doubt::Unknown("it has too many links".into()));
    }
    let target = plain(&std::fs::read_link(&path).map_err(unknown)?);
    let text = target.to_string_lossy();
    match start(&text) {
        (Start::Network(_), _) => Err(Doubt::Network),
        (Start::Here, _) => walk(dir.to_path_buf(), &text, links),
        (Start::Root, _) => walk(root_of(dir), &text, links),
        (Start::Drive(_) | Start::DriveFolder(_), names) => {
            let root = PathBuf::from(format!("{}\\", &text[..2]));
            match local(&root) {
                None => Ok(None),
                Some(false) => Err(Doubt::Network),
                Some(true) => walk(root, names, links),
            }
        }
    }
}

fn nothing(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{InvalidFilename, NotADirectory, NotFound};
    matches!(error.kind(), NotFound | NotADirectory | InvalidFilename)
}

/// Where `path`, without wildcards, leads from the folder `from`, whose own links are followed.
fn walk(from: PathBuf, path: &str, links: &mut usize) -> Result<Option<PathBuf>, Doubt> {
    let mut at = from;
    for name in path.split(slash) {
        match name {
            "" | "." => {}
            ".." => {
                at.pop();
            }
            name => match step(&at, name, links)? {
                Some(next) => at = next,
                None => return Ok(None),
            },
        }
    }
    Ok(Some(at))
}

/// Every place that `names` lead to from `from`, their wildcards read as a shell reads them. A `..`
/// is the folder above the one that the names before it lead to, links followed.
fn matching(from: &Path, names: &[String]) -> Result<Vec<Match>, Doubt> {
    let mut left = MOST_NAMES;
    let mut found = vec![Match {
        place: from.to_path_buf(),
        name: String::new(),
    }];
    let step = |dir: &Path, name: &str| {
        let place = step(dir, name, &mut 0)?;
        let name = name.to_owned();
        Ok(place.map(|place| Match { place, name }))
    };
    for name in names {
        if name == ".." {
            for Match { place, .. } in &mut found {
                place.pop();
            }
            continue;
        }
        let mut next = Vec::new();
        for Match { place: dir, .. } in &found {
            next.extend(step(dir, name)?);
            if !wild(name) {
                continue;
            }
            let pattern = name.to_lowercase();
            for (entry, _) in entries(dir)? {
                left = left
                    .checked_sub(1)
                    .ok_or_else(|| Doubt::Unknown("its wildcard has too much to match".into()))?;
                if entry != *name && wildcard_matches(&pattern, &entry.to_lowercase()) {
                    next.extend(step(dir, &entry)?);
                }
            }
        }
        found = next;
    }
    Ok(found)
}

/// Whether a `.proofkin` folder with profiles in it is anywhere below `folders`. No link is followed,
/// and one of that name counts.
fn profiles_below(mut folders: Vec<PathBuf>) -> Result<bool, Doubt> {
    let unknown = |error: std::io::Error| Doubt::Unknown(error.to_string());
    let mut left = MOST_NAMES;
    while let Some(folder) = folders.pop() {
        let list = match std::fs::read_dir(&folder) {
            Ok(list) => list,
            Err(error) if nothing(&error) => continue,
            Err(error) => return Err(unknown(error)),
        };
        for entry in list {
            left = left
                .checked_sub(1)
                .ok_or_else(|| Doubt::Unknown("its wildcard has too much to match".into()))?;
            let entry = entry.map_err(unknown)?;
            let kind = entry.file_type().map_err(unknown)?;
            let named = |name: &str, wanted| name.eq_ignore_ascii_case(wanted);
            if named(&entry.file_name().to_string_lossy(), super::REPOSITORY_DIR)
                && (kind.is_symlink()
                    || entries(&entry.path())?
                        .iter()
                        .any(|(name, _)| named(name, super::PROFILES_DIR)))
            {
                return Ok(true);
            }
            if kind.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    Ok(false)
}

/// The names in the folder `dir`, and what each is: none if it is no folder.
fn entries(dir: &Path) -> Result<Vec<(String, Entry)>, Doubt> {
    if !super::may_look(dir) {
        return Err(Doubt::Network);
    }
    let unknown = |error: std::io::Error| Doubt::Unknown(error.to_string());
    let list = match std::fs::read_dir(dir) {
        Ok(list) => list,
        Err(error) if nothing(&error) => return Ok(Vec::new()),
        Err(error) => return Err(unknown(error)),
    };
    list.map(|entry| {
        let entry = entry.map_err(unknown)?;
        let kind = match entry.file_type() {
            Ok(kind) if kind.is_dir() => Entry::Folder,
            Ok(kind) if kind.is_file() => Entry::File,
            _ => Entry::Link,
        };
        Ok((entry.file_name().to_string_lossy().into(), kind))
    })
    .collect()
}

/// The words of `text` as a shell may name a command, each with where it starts: letters, digits,
/// `-`, `_` and `$`, so that `$cd` isn't `cd`.
fn named(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || "-_$".contains(c)))
        .filter(|word| !word.is_empty())
        .map(|word| (word.as_ptr() as usize - text.as_ptr() as usize, word))
}

/// `text` in lowercase, as a shell reads its names: without the escapes it drops from one
/// (`` i`ex ``, `c^d`).
fn unescaped(text: &str) -> String {
    text.to_lowercase().replace(['`', '^'], "")
}

/// Where `text`, a shell command, has the lines of a here-string (`@'` … `'@`) or a here-document
/// (`<<EOF`), and whether the shell leaves each as it is. Not one that a comment may open, or that
/// runs a command of its own (`$(...)`).
fn bodies(text: &str) -> Vec<(Range<usize>, bool)> {
    static OPEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m)@(['"])[ \t]*\r?\n|<<-?[ \t]*(['"]?)(\w+)(['"]?)[^\n]*\n"#)
            .expect("valid regex")
    });
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(open) = OPEN.captures_at(text, from) {
        let whole = open.get(0).expect("the whole match");
        let line = text[..whole.start()].rfind('\n').map_or(0, |at| at + 1);
        let quote = open
            .get(1)
            .or_else(|| open.get(2))
            .map_or("", |q| q.as_str());
        let ends = |line: &str| match open.get(3) {
            Some(end) => line.trim() == end.as_str(),
            None => line.starts_with(&format!("{quote}@")),
        };
        let mut at = whole.end();
        let mut end = None;
        for line in text[at..].split_inclusive('\n') {
            if ends(line) {
                end = Some(at);
                break;
            }
            at += line.len();
        }
        let Some(end) = end else {
            break;
        };
        let body = whole.end()..end;
        let runs = quote != "'"
            && (text[body.clone()].contains("$(") || {
                open.get(3).is_some() && quote.is_empty() && text[body.clone()].contains('`')
            });
        if !runs && !text[line..whole.start()].contains('#') {
            let literal = quote == "'" || (open.get(3).is_some() && !quote.is_empty());
            found.push((body, literal));
        }
        from = end;
    }
    found
}

/// The folder a shell command is in, from each place in its text.
enum Folders {
    /// From each of these places on, in their order.
    Known(Vec<(usize, PathBuf)>),
    /// No one can tell: it may be in the workspace's root or any folder the command names.
    Unknown(Vec<PathBuf>),
}

/// Which names with a wildcard in a word count as `.proofkin` or as `profiles`.
#[derive(Clone, Copy)]
pub(super) struct Wildcards {
    pub(super) proofkin: bool,
    pub(super) profiles: bool,
}

/// How a shell command uses a word.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// A command may take it as a path.
    Argument,
    /// It is in text that no shell runs: a script, or a quoted string that holds more.
    Text,
}

/// A place that a word may lead to.
struct Place {
    /// The root of its drive, and its names from there.
    root: PathBuf,
    names: Vec<String>,
    /// The word from the folder it counts from, its `..` kept: a system follows a link first.
    written: PathBuf,
}

/// Where a shell command's words lead.
pub(super) struct Places<'a> {
    workspace: &'a Workspace,
    text: &'a str,
    /// The workspace's root without Windows' `\\?\`, under which Windows reads no name as it
    /// does in a command.
    root: PathBuf,
    folders: Folders,
    /// Where the text has here-strings and here-documents, and surely quoted strings.
    bodies: Vec<Range<usize>>,
    strings: Vec<Range<usize>>,
    /// Where the shell surely puts nothing in the place of a variable.
    literal: Vec<Range<usize>>,
    /// Where it likely has a search's regex.
    regexes: Vec<Range<usize>>,
    /// Where a PowerShell command has a `..` that it only shows ([`patterns::shown`]).
    shown: Vec<Range<usize>>,
    /// Where a POSIX shell's command has what it only prints ([`patterns::printed`]).
    printed: Vec<Range<usize>>,
    /// Where it has the folders that a `mkdir` makes ([`patterns::made_folders`]).
    made: Vec<Range<usize>>,
    /// Whether it names a shell, which may run any text in it.
    runs_text: bool,
    /// Whether it may make a drive.
    makes_drives: bool,
    /// Whether the temp folder's variables may lead elsewhere than to the step's own.
    sets_temp: bool,
    /// Whether it may use a path in PowerShell's own process ([`uses_dotnet`]).
    dotnet: bool,
    /// From each of these places on, whether what a word says may be used only later ([`held`]).
    held: Vec<(usize, bool)>,
    lookups: Lookups,
    variables: Variables<'a>,
}

/// What is known of the variables that a command names, each asked once.
struct Variables<'a> {
    command: Command<'a>,
    /// Where each has a value, and where only a plain assignment gives it one ([`Scan::plain`]).
    scans: RefCell<HashMap<(String, bool), Scan<'a>>>,
    /// Whether each may have none ([`emptied`]), where an argument of the shell's counts as one and
    /// where it doesn't, and strictly or not.
    empty: RefCell<HashMap<(String, bool, bool), bool>>,
    /// How many of those questions, each asked by the one before, are open.
    depth: Cell<usize>,
    /// The text that each has ([`literal_value`]).
    literal: RefCell<HashMap<String, Option<&'a str>>>,
}

impl<'a> Variables<'a> {
    fn new(command: Command<'a>) -> Self {
        Self {
            command,
            scans: RefCell::default(),
            empty: RefCell::default(),
            depth: Cell::default(),
            literal: RefCell::default(),
        }
    }
}

/// From where on in `text` a word is in a block, in parentheses or in what a statement assigns, so
/// that what it says may be used only later, and from where on it isn't. A shell may run what one of
/// `strings`, its quoted ones, holds: a word is in a block if it is with their braces or without.
fn held(text: &str, strings: &[Range<usize>]) -> Vec<(usize, bool)> {
    let mut found = vec![(0, false)];
    // The braces and the parentheses still open: in all of the text, and outside its strings.
    let (mut all, mut outside) = ([0_usize; 2], [0_usize; 2]);
    let mut assigned = false;
    for (at, c) in text.char_indices() {
        match c {
            '{' | '}' | '(' | ')' => {
                let kind = usize::from(matches!(c, '(' | ')'));
                let before = strings.partition_point(|string| string.start <= at);
                let quoted = before > 0 && at < strings[before - 1].end;
                let counts = [Some(&mut all), (!quoted).then_some(&mut outside)];
                for open in counts.into_iter().flatten() {
                    // One that closes nothing opens no debt: `echo '}'`.
                    open[kind] = match c {
                        '{' | '(' => open[kind] + 1,
                        _ => open[kind].saturating_sub(1),
                    };
                }
            }
            '=' => assigned = true,
            ';' | '\n' => assigned = false,
            _ => continue,
        }
        let now = assigned || all.iter().chain(&outside).any(|&open| open > 0);
        if found.last().is_some_and(|&(_, before)| before != now) {
            found.push((at + 1, now));
        }
    }
    found
}

/// Whether `text`, in lowercase and without its escapes, hands a shell text to run by the option of
/// one of [`CALLERS`]: `npx -yc "..."`, `npm exec --call "..."`.
fn calls_shell(text: &str) -> bool {
    text.split([';', '\n', '|', '&']).any(|command| {
        let mut words = named(command).map(|(_, word)| word);
        words.any(|word| CALLERS.contains(&word))
            && words.any(|word| {
                let short = word.len() <= 4 && !word.starts_with("--") && word.contains('c');
                word.starts_with("--cal") || (word.starts_with('-') && short)
            })
    })
}

impl<'a> Places<'a> {
    pub(super) fn new(workspace: &'a Workspace, text: &'a str) -> Self {
        let scripts = bodies(text);
        let bodies: Vec<_> = scripts.iter().map(|(body, _)| body.clone()).collect();
        let mut outside = String::new();
        let mut from = 0;
        for body in &bodies {
            outside.push_str(&text[from..body.start]);
            from = body.end;
        }
        outside.push_str(&text[from..]);
        let outside = unescaped(&outside);
        let runs_text = SHELL_NAMES.iter().any(|name| outside.contains(name))
            || calls_shell(&outside)
            || named(&outside).any(|(at, word)| {
                // `x.sh` is a script's name, `cmd.exe` a shell's.
                SHELLS.contains(&word) && !(word.ends_with("sh") && outside[..at].ends_with('.'))
            });
        let commands = if runs_text { unescaped(text) } else { outside };
        let names = |name: &str| named(&commands).any(|(_, word)| word == name);
        let strings = super::quoted_strings(text);
        // A POSIX shell's escaped quotes may open and close other strings than these.
        let escapes_quotes = !cfg!(windows) && (text.contains("\\'") || text.contains("\\\""));
        let literal = strings
            .iter()
            .filter(|string| text[..string.start].ends_with('\''))
            .chain(scripts.iter().filter(|it| it.1).map(|(body, _)| body))
            .filter(|_| !runs_text && !escapes_quotes)
            .cloned()
            .collect();
        let quoted: Vec<_> = strings
            .iter()
            .chain(&bodies)
            .filter(|_| !runs_text)
            .collect();
        let dotnet = cfg!(windows) && uses_dotnet(text, &quoted);
        // Each is three bytes long.
        let unsure = [text.find(patterns::CURLY_QUOTES), text.find("--%")];
        let unsure = unsure.into_iter().flatten().min().map(|at| at + 3);
        let command = Command {
            text,
            ps: cfg!(windows),
            runs_text,
            bodies: scripts.into(),
            unsure: unsure.filter(|_| cfg!(windows)),
        };
        let mut places = Self {
            workspace,
            text,
            root: plain(&workspace.root),
            folders: Folders::Unknown(Vec::new()),
            held: held(text, &strings),
            shown: match cfg!(windows) && !runs_text {
                true => patterns::shown(text, &strings),
                false => Vec::new(),
            },
            bodies,
            strings,
            literal,
            regexes: patterns::likely_regexes(text),
            printed: match cfg!(windows) {
                true => Vec::new(),
                false => patterns::printed(text),
            },
            made: match cfg!(windows) {
                true => Vec::new(),
                false => patterns::made_folders(text),
            },
            runs_text,
            makes_drives: DRIVE_MAKERS.iter().any(|name| names(name))
                || names("mount")
                || (names("net") && names("use")),
            sets_temp: sets_temp(text),
            dotnet,
            lookups: Lookups::default(),
            variables: Variables::new(command),
        };
        let changers = named(&commands)
            .filter(|(_, word)| CHANGERS.contains(word))
            .count();
        let lower = text.to_lowercase();
        let hidden = HIDDEN_CHANGERS
            .iter()
            .any(|name| lower.contains(name) && !named(&commands).any(|(_, word)| word == *name));
        places.folders = match places.follow() {
            Some(moves) if moves.len() == changers + 1 && !hidden => Folders::Known(moves),
            _ => Folders::Unknown(places.named_folders()),
        };
        places
    }

    /// Why `text`, which a command only writes ([`super::shell_writes::only_written`]), is
    /// refused, or `None`: for a word that names a credential file or Proofkin's profiles, or a
    /// full path to something outside, on another machine or a device. What else it says leads
    /// nowhere from the command.
    pub(super) fn written(workspace: &'a Workspace, text: &'a str) -> Option<String> {
        let root = plain(&workspace.root);
        let places = Self {
            workspace,
            text,
            folders: Folders::Known(vec![(0, root.clone())]),
            root,
            bodies: std::iter::once(0..text.len()).collect(),
            strings: Vec::new(),
            literal: std::iter::once(0..text.len()).collect(),
            regexes: Vec::new(),
            shown: Vec::new(),
            printed: Vec::new(),
            made: Vec::new(),
            runs_text: false,
            makes_drives: false,
            sets_temp: true,
            dotnet: false,
            held: Vec::new(),
            lookups: Lookups::default(),
            variables: Variables::new(Command {
                text,
                ps: cfg!(windows),
                runs_text: false,
                bodies: Rc::default(),
                unsure: None,
            }),
        };
        super::command_words(text)
            .into_iter()
            .map(|(at, word)| (at..at + word.len(), word.to_owned()))
            .chain(places.whole_words())
            .find_map(|(span, word)| places.written_word(&span, &word))
            .or_else(|| places.too_many())
    }

    /// Why `word`, at `span` of a text that is only written, is refused.
    fn written_word(&self, span: &Range<usize>, word: &str) -> Option<String> {
        if NO_FILES.contains(&word) || word.chars().all(slash) {
            return None;
        }
        let lower = word.to_lowercase();
        let profiles = lower.contains(super::SHORT_REPOSITORY_DIR)
            || super::proofkin_names(&lower, false)
                .iter()
                .any(|&(_, end, _)| super::leads_into_profiles(&lower[end..], false));
        if profiles {
            return Some(format!(
                "{word} may lead to Proofkin's profiles, which text that a command writes may \
                 not name"
            ));
        }
        let link = url(word);
        let path = match &link {
            Some(Link::File(path) | Link::Machine(path)) => path,
            Some(Link::Network) => return None,
            None => word,
        };
        let full = match start(path) {
            (Start::Drive(_), _) => true,
            // Windows reads `/\` as `\\` too, but in a script it starts a regex (`/\n/g`).
            (Start::Network(rest), _) => {
                let written = !cfg!(windows) || path.starts_with(r"\\") || path.starts_with("//");
                written && self.names_machine(span.start, rest)
            }
            (Start::Root, _) => !cfg!(windows),
            (Start::DriveFolder(_) | Start::Here, _) => false,
        };
        if full {
            let next = self.text[span.end..].chars().next();
            return self.judge(span, path, Use::Text, next);
        }
        super::is_sensitive(Path::new(&path.replace('\\', "/")))
            .then(|| format!("{word} may contain credentials"))
    }

    /// Whether the command names the home folder in a way of its own: by a `cd` without a folder,
    /// also in text it hands a POSIX shell, or by an account's name (`~root/x`). A word in one of
    /// `skipped` is no path.
    pub(super) fn goes_home(&self, skipped: &[Range<usize>]) -> bool {
        static ACCOUNT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^~[A-Za-z_][\w.-]*(?:/|$)").expect("valid regex"));
        let bare = patterns::bare_changes(self.text);
        if bare.into_iter().any(|at| !self.in_script(at)) {
            return true;
        }
        if cfg!(windows) {
            return false;
        }
        let handed = |(_, text): &(Range<usize>, String)| {
            text.contains([';', '&', '|', '\n']) && !patterns::bare_changes(text).is_empty()
        };
        let quoted = |at: usize| !self.runs_text && self.text[..at].ends_with(['\'', '"']);
        (self.runs_text && patterns::quoted_arguments(self.text).iter().any(handed))
            || super::command_words(self.text).iter().any(|&(at, word)| {
                ACCOUNT.is_match(word)
                    && !self.in_script(at)
                    && !quoted(at)
                    && !skipped.iter().any(|span| span.contains(&at))
            })
    }

    /// The folder the command is in from the start and after each command that surely changes it,
    /// to a folder that is there and in the workspace: a plain one, at the top of the command.
    /// `None` if one goes where this can't tell: also into a folder that a command before it may
    /// have put elsewhere or made a link (`mv ui u2; cd ui`), or if the folder it went into may be
    /// moved or removed after that (`cd ui; mv ../ui ../../u2`), or if a command after it may run
    /// without it (`x && cd ui; y`). The workspace's root stays.
    fn follow(&self) -> Option<Vec<(usize, PathBuf)>> {
        let changers = if cfg!(windows) {
            CHANGERS
        } else {
            POSIX_CHANGERS
        };
        let mut moves = vec![(0, self.root.clone())];
        let mut pushed = Vec::new();
        for command in patterns::plain_commands(self.text) {
            let (name, args) = command.words.split_first()?;
            let name = match cfg!(windows) {
                true => name.to_lowercase(),
                false => name.clone(),
            };
            if COMPOUNDS.contains(&name.as_str()) {
                break;
            }
            if !changers.contains(&name.as_str()) {
                continue;
            }
            let here = moves.last().map(|(_, folder)| folder.clone())?;
            let folder = match (name.as_str(), args) {
                ("popd" | "pop-location", []) => pushed.pop()?,
                ("popd" | "pop-location", _) => return None,
                (_, [folder]) => self.folder(&here, folder)?,
                (_, [option, folder])
                    if cfg!(windows)
                        && ["-path", "-literalpath"].contains(&option.to_lowercase().as_str()) =>
                {
                    self.folder(&here, folder)?
                }
                _ => return None,
            };
            if command.skippable || (!command.kept && folder != self.root) {
                return None;
            }
            if ["pushd", "push-location"].contains(&name.as_str()) {
                pushed.push(here);
            }
            moves.push((command.end, folder));
        }
        let away = |at: usize| {
            let now = moves.iter().rfind(|(from, _)| *from <= at);
            now.is_some_and(|(_, folder)| *folder != self.root)
        };
        let displaced = patterns::displacing(self.text, self.runs_text)
            .into_iter()
            .any(|at| away(at) && !self.in_script(at));
        (!displaced).then_some(moves)
    }

    /// The folder `word` names from `here`, if it is there, in the workspace or a folder reads
    /// may be in, and on no link's way, but for one above the workspace.
    fn folder(&self, here: &Path, word: &str) -> Option<PathBuf> {
        if word.starts_with(['-', '~', '@']) || wild(word) {
            return None;
        }
        let word = self.expanded(word);
        if word.contains(['$', '%']) {
            return None;
        }
        let (root, names) = match start(&word) {
            (Start::Here, rest) => (root_of(here), names(names_in(here), rest)),
            (Start::Root, rest) => (root_of(here), names(Vec::new(), rest)),
            (Start::Drive(drive), rest) => (
                PathBuf::from(format!("{drive}:\\")),
                names(Vec::new(), rest),
            ),
            (Start::DriveFolder(_) | Start::Network(_), _) => return None,
        };
        let path = joined(&root, &names);
        // A look on another machine's drive would contact it. A script's every word may be asked for
        // here: most are in no list.
        let climbs = word.split(slash).any(|name| name == "..");
        if local(&root) != Some(true) || (!climbs && self.in_lists(&path) == Some(false)) {
            return None;
        }
        let walked = self.walk(&path).ok()?;
        let (Some(found), links) = &*walked else {
            return None;
        };
        if !found.is_dir() || !self.allows(&path) {
            return None;
        }
        match links {
            0 => Some(path),
            _ => self.own_name(&path),
        }
    }

    /// The folder in the workspace that `path` names past a link above it, by its own name: macOS's
    /// `/tmp` is a link, so the workspace `/private/tmp/ws` is `/tmp/ws` too. `None` if another link is
    /// on its way.
    fn own_name(&self, path: &Path) -> Option<PathBuf> {
        let is_root = |it: &&Path| {
            let real = self.resolve(it);
            real.is_ok_and(|real| real.as_ref().as_ref() == Some(&self.workspace.root))
        };
        let own = path.ancestors().find(is_root)?;
        let own = joined(&self.root, &names_in(path)[names_in(own).len()..]);
        let plain = own != path && matches!(&*self.walk(&own).ok()?, (Some(_), 0));
        plain.then_some(own)
    }

    /// The workspace's root and every folder the command names, from there or from another one.
    fn named_folders(&self) -> Vec<PathBuf> {
        const MOST: usize = 64;
        let mut folders = vec![self.root.clone()];
        // How many of the folders each word was read from, as one may lead to more from a later one.
        let mut read = HashMap::new();
        for (_, word) in super::command_words(self.text) {
            let known = folders.len();
            let from = read.insert(word, known).unwrap_or(0);
            for n in from..known {
                if folders.len() >= MOST || self.lookups.too_many() {
                    return folders;
                }
                if let Some(folder) = self.folder(&folders[n], word)
                    && !folders.contains(&folder)
                {
                    folders.push(folder);
                }
            }
        }
        folders
    }

    /// The folders the word at `at` may count from.
    fn from(&self, at: usize, used: Use) -> Vec<&PathBuf> {
        let moves = match &self.folders {
            Folders::Unknown(folders) => return folders.iter().collect(),
            Folders::Known(moves) => moves,
        };
        if let [(_, only)] = moves.as_slice() {
            return vec![only];
        }
        let now = moves.iter().rposition(|&(from, _)| from <= at).unwrap_or(0);
        // What a block, a string or a variable holds may be used only later.
        let later = used == Use::Text || {
            let next = self.held.partition_point(|&(from, _)| from <= at);
            next > 0 && self.held[next - 1].1
        };
        let end = if later { moves.len() } else { now + 1 };
        let mut folders: Vec<&PathBuf> = moves[now..end].iter().map(|(_, it)| it).collect();
        if self.dotnet && !self.changes_folder(at) && !folders.contains(&&self.root) {
            folders.push(&self.root);
        }
        folders
    }

    /// Whether the word at `at` is one that a command changes the shell's folder to.
    fn changes_folder(&self, at: usize) -> bool {
        let before = &self.text[..at];
        let statement = &before[before.rfind([';', '\n', '&', '|']).map_or(0, |at| at + 1)..];
        let mut words = named(statement);
        !statement.contains('(')
            && words.next().is_some_and(|(_, name)| {
                CHANGERS
                    .iter()
                    .any(|changer| changer.eq_ignore_ascii_case(name))
            })
    }

    /// How the command uses what is at `span`.
    fn used(&self, span: &Range<usize>) -> Use {
        let holds = |text: &Range<usize>| text.start <= span.start && span.end <= text.end;
        let text = !self.runs_text
            && (self.bodies.iter().any(holds)
                || self
                    .strings
                    .iter()
                    .any(|s| holds(s) && s.len() > span.len()));
        if text { Use::Text } else { Use::Argument }
    }

    /// Whether `at` is in a here-string or here-document that no shell runs.
    fn in_script(&self, at: usize) -> bool {
        !self.runs_text && self.bodies.iter().any(|body| body.contains(&at))
    }

    /// `word` with a variable of the temp folder at its start replaced by the step's own.
    fn expanded(&self, word: &str) -> String {
        match in_temp(word, cfg!(windows)).filter(|_| !self.sets_temp) {
            Some(rest) => format!("{}{rest}", self.root.join(TEMP_DIR).display()),
            None => word.to_owned(),
        }
    }

    /// Whether the word at `at` is only the backslashes of an escape before a separator of the
    /// scan (`a\|b`) or a script's (`'\\'`), not the drive's root.
    fn only_escapes(&self, at: usize, word: &str) -> bool {
        if !word.chars().all(|c| c == '\\' || c == '/') || !word.starts_with('\\') {
            return false;
        }
        let span = at..at + word.len();
        if self.in_script(at) {
            return true;
        }
        let before = &self.text[..at];
        if !self.text[span.end..].starts_with(['|', '(', ')', '{', '}']) {
            return false;
        }
        let within = |s: &Range<usize>| s.start <= at && span.end < s.end;
        let regex = self.regexes.iter().any(|regex| regex.contains(&at));
        let apart = before.ends_with(|c: char| c.is_whitespace() || ",;=".contains(c));
        // Past an escaped quote it goes on with that word.
        (before.ends_with("\\\"") && !self.runs_text)
            || (self.strings.iter().any(within) && ((!self.runs_text && !apart) || regex))
    }

    /// Whether the word at `at` goes on from a closing quote, brace or parenthesis, with which the
    /// scan ended what comes before it: `"$dir"/x`, `${dir}/x`.
    fn glued(&self, at: usize) -> bool {
        let mut before = self.text[..at].chars().rev();
        match before.next() {
            // A script's own quotes join nothing to it: Python's `r'...'`.
            _ if self.in_script(at) => false,
            Some(')' | '}') => true,
            Some('\'' | '"' | '`') => before
                .next()
                .is_some_and(|c| !(c.is_whitespace() || "([{,;=|&:@'\"".contains(c))),
            _ => false,
        }
    }

    /// Whether the shell may put something in the place of a variable at `span`: not in single
    /// quotes, nor past a POSIX shell's escape. So it may in a path that the command's text
    /// doesn't have, whose `span` is empty.
    fn expands(&self, span: &Range<usize>) -> bool {
        let expanded = |at: usize| {
            let before = &self.text[..at];
            let escapes = before.len() - before.trim_end_matches('\\').len();
            let escaped = !cfg!(windows) && !self.runs_text && escapes % 2 == 1;
            !escaped && !self.literal.iter().any(|it| it.contains(&at))
        };
        let mut variables = self.text[span.clone()].match_indices('$');
        span.is_empty() || variables.any(|(at, _)| expanded(span.start + at))
    }

    /// `path`, at `span`, with the text that the command surely gave the variable at its start, if
    /// it has a `..`, which that text may hold or lose: `$ui='ui'; node $ui\..\tools\check.js`.
    /// Not if another variable in it may lead anywhere too, nor where the variable may keep a value
    /// of its own (`[ -n "$ui" ] || ui=ui`).
    fn filled(&self, span: &Range<usize>, path: &str) -> Option<String> {
        let (name, rest) = path.strip_prefix('$')?.split_at(path.find(slash)? - 1);
        let plain = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !plain
            || !rest.split(slash).any(|name| name == "..")
            || rest.contains('$')
            || AUTOMATIC.contains(&name.to_lowercase().as_str())
            || span.is_empty()
            || self.runs_text
            || !self.expands(span)
        {
            return None;
        }
        let known = self.variables.literal.borrow().get(name).copied();
        let value = known.unwrap_or_else(|| {
            let value = literal_value(self.text, name, cfg!(windows));
            let mut literal = self.variables.literal.borrow_mut();
            literal.insert(name.to_owned(), value);
            value
        })?;
        self.assigned(name, span.start, true)
            .then(|| format!("{value}{rest}"))
    }

    /// `path`, at `span`, from the folder that a variable at its start may hold (`$PWD`), if a `..`
    /// leads out of that folder.
    fn led<'p>(&self, span: &Range<usize>, path: &'p str) -> &'p str {
        let holds = match path.starts_with('$') {
            true => self.expands(span),
            false => cfg!(windows) && self.runs_text && path.starts_with('%'),
        };
        match path.find(slash) {
            Some(end) if holds && leaves_its_folder(&path[end..]) => {
                path[end..].trim_start_matches(slash)
            }
            _ => path,
        }
    }

    /// Whether the variable `name` surely has a value at `span`: from the command, or the shell's own.
    /// `loose`: whether one that gets an argument of the shell's (`d="$1"`) does. One that a part of
    /// another's or a command's output may leave empty (`d=${x%/*}`, `d=$(x)`) has one only from a
    /// plain assignment, and where no other variable takes it (`strict`).
    fn given(&self, name: &str, span: &Range<usize>, loose: bool, strict: bool) -> bool {
        if cfg!(windows) && name.eq_ignore_ascii_case("pwd") {
            return true;
        }
        // A path that the text doesn't have as it is may be anywhere in it.
        let at = match span.is_empty() {
            true => self.text.len(),
            false => span.start,
        };
        // What isn't strictly empty isn't empty at all.
        if !self.may_be_empty(name, loose, true) {
            return name == "PWD" || self.assigned(name, at, false);
        }
        !self.may_be_empty(name, loose, false)
            && (name == "PWD" || (!strict && self.assigned(name, at, true)))
    }

    /// Whether the command surely gives the variable `name` a value before `at` ([`Scan::set_at`]),
    /// by a plain assignment if `plain`.
    fn assigned(&self, name: &str, at: usize, plain: bool) -> bool {
        let Variables { command, scans, .. } = &self.variables;
        let mut scans = scans.borrow_mut();
        let scan = scans
            .entry((name.to_owned(), plain))
            .or_insert_with(|| Scan::new(command.clone(), name, 0, plain));
        scan.set_at(at)
    }

    /// Whether the command may give the variable `name` no value ([`emptied`]), as one that is set
    /// from itself may have none, and one at the end of a long chain (`a=x; b=$a; c=$b; ...`).
    fn may_be_empty(&self, name: &str, loose: bool, strict: bool) -> bool {
        let Variables { empty, depth, .. } = &self.variables;
        let asked = (name.to_owned(), loose, strict);
        if let Some(&known) = empty.borrow().get(&asked) {
            return known;
        }
        if depth.get() >= MOST_VARIABLES {
            return true;
        }
        empty.borrow_mut().insert(asked.clone(), true);
        depth.set(depth.get() + 1);
        let has = |from: &str, at| self.has(from, at, loose);
        let found = emptied(self.text, name, cfg!(windows), strict, &has);
        depth.set(depth.get() - 1);
        empty.borrow_mut().insert(asked, found);
        found
    }

    /// Whether the variable `name`, from which another one gets its value at `at`, has one: an
    /// argument of the shell's (if `loose`), the step's own temp folder, or one that is
    /// [`Self::given`].
    fn has(&self, name: &str, at: usize, loose: bool) -> bool {
        let ps = cfg!(windows);
        if !ps && name.starts_with(|c| matches!(c, '1'..='9')) {
            return loose && !gives_arguments(self.text);
        }
        if !self.sets_temp && in_temp(&format!("${name}"), ps) == Some("") {
            return true;
        }
        let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_');
        plain && self.given(name, &(at..at + 1), loose, true)
    }

    /// Whether something is where `path`, an argument at `span`, leads if the variables it starts
    /// with have no value: `$x/etc/passwd` is then `/etc/passwd`. Not one that the command surely
    /// gives a value before it. One that gets an argument of the shell's, which may be none, has a
    /// value only where that matters little: in `mkdir $d/bin`, which then makes a folder of the root
    /// and reads nothing. Any other command may read `$d/etc`, and `$d/etc/x` or `$d/*` is in the
    /// system's folders.
    fn unset(&self, span: &Range<usize>, path: &str) -> bool {
        static VARIABLES: LazyLock<Regex> = LazyLock::new(|| {
            let environment = if cfg!(windows) { "(?i:env:)?" } else { "" };
            Regex::new(&format!(r"^(?:\${environment}\w+)+")).expect("valid regex")
        });
        let Some(variables) = VARIABLES.find(path) else {
            return false;
        };
        let rest = &path[variables.end()..];
        if !rest.starts_with(slash) || rest.chars().all(slash) || !self.expands(span) {
            return false;
        }
        let only = rest.trim_matches(slash);
        let made = |it: &Range<usize>| it.start <= span.start && span.end <= it.end;
        let loose = !only.contains(slash)
            && !wild(only)
            && !only.chars().all(|c| c == '.')
            && self.made.iter().any(made);
        let mut names = variables.as_str().split('$').skip(1);
        if names.any(|name| self.given(name, span, loose, false)) {
            return false;
        }
        let Some(places) = self.starts(span.start, Use::Argument, rest) else {
            return true;
        };
        places.iter().any(|Place { root, names, .. }| {
            let place = joined(root, names);
            !super::is_within(&place, &self.root)
                && !self.workspace.in_outputs(&place.to_string_lossy())
                && self.search(root, names).unwrap_or(true)
        })
    }

    /// `names`, those of the word `path` at `span`, as far as the command says them: up to one that
    /// the shell puts something in, which may be any name that starts as it does. That is a
    /// variable, one of `cmd` (`%x%`), or a POSIX shell's braces (`/et{c,x}`). `next` comes after
    /// the word.
    fn known(
        &self,
        span: &Range<usize>,
        path: &str,
        used: Use,
        next: Option<char>,
        names: &[String],
    ) -> Vec<String> {
        let mut read = names.to_vec();
        if let Some(next @ ('{' | '(')) = next {
            match read.last_mut().filter(|_| !path.ends_with(slash)) {
                Some(name) => name.push(next),
                None => read.push(next.into()),
            }
        }
        let expands = self.expands(span);
        let braces = !cfg!(windows) && used == Use::Argument;
        let percents = cfg!(windows) && self.runs_text;
        let found = |name: &str| {
            let variable = VARIABLE.find(name).filter(|_| expands);
            let brace = name.find('{').filter(|_| braces);
            let percent = name.find('%').filter(|_| percents);
            [variable.map(|it| it.start()), brace, percent]
                .into_iter()
                .flatten()
                .min()
        };
        let first = read
            .iter()
            .enumerate()
            .find_map(|(n, name)| Some((n, found(name)?)));
        let Some((n, at)) = first else {
            return names.to_vec();
        };
        read.truncate(n + 1);
        read[n].truncate(at);
        read[n].push('*');
        read
    }

    /// Which wildcards of the word at `at` count: those that match one that is there, or all of
    /// them where this can't tell which folder the word leads from.
    pub(super) fn wildcards(&self, at: usize, word: &str) -> Wildcards {
        let mut found = Wildcards {
            proofkin: false,
            profiles: false,
        };
        if !word.contains(['*', '?', '[']) {
            return found;
        }
        let all = Wildcards {
            proofkin: true,
            profiles: true,
        };
        let unread = !word.is_ascii() || word.contains(['$', '%', '~']);
        let Folders::Known(_) = &self.folders else {
            return all;
        };
        if self.glued(at) || unread {
            return all;
        }
        // A switch's value, or a file at a Git revision.
        let drive = matches!(start(word).0, Start::Drive(_) | Start::DriveFolder(_));
        let path = match word.split_once(':') {
            Some((_, rest)) if !drive => rest,
            _ => word,
        };
        // A `**` finds folders at any depth where a POSIX shell's option says so, or in one that
        // always does, but none that starts with a dot unless a name after it does or another option
        // says so.
        static DEEP: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)globstar|\b(?:zsh|ksh|fish)\b").expect("valid regex")
        });
        static DOTTED: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"[/\\]\.[^/\\]*[*?\[]").expect("valid regex"));
        let deep = !cfg!(windows) && (DEEP.is_match(self.text) || DOTTED.is_match(path));
        let Ok(starts) = self.starts_of(at, Use::Text, path) else {
            return all;
        };
        for Place { root, names, .. } in starts.unwrap_or_default() {
            for end in 1..=names.len() {
                if !wild(&names[end - 1]) {
                    continue;
                }
                let into_profiles = || {
                    (end..names.len()).any(|from| {
                        super::leads_into_profiles(&names[from..].join("/").to_lowercase(), true)
                    })
                };
                if deep
                    && names[end - 1] == "**"
                    && into_profiles()
                    && self.below(&root, &names[..end - 1]).unwrap_or(true)
                {
                    return all;
                }
                let Ok(places) = self.matching(&root, &names[..end]) else {
                    return all;
                };
                for Match { place, name } in &*places {
                    let target = place.file_name().unwrap_or_default().to_string_lossy();
                    for name in [name, &*target] {
                        found.proofkin |= name.eq_ignore_ascii_case(super::REPOSITORY_DIR);
                        found.profiles |= name.eq_ignore_ascii_case(super::PROFILES_DIR);
                    }
                }
            }
        }
        found
    }

    /// The places that `path`, at `at` in the command, may lead to. `None` if it is on another
    /// machine or where this can't tell, and none if its drive isn't there.
    fn starts(&self, at: usize, used: Use, path: &str) -> Option<Vec<Place>> {
        self.starts_of(at, used, path).ok().flatten()
    }

    /// The places that `path`, written as `written`, leads to from the folder `from`: with its `..`
    /// taken out by its text, as Windows and a shell's `cd` do, and in a POSIX shell also as the
    /// system does for its commands, which follows a link first (`link/../x`).
    fn leads(&self, from: &Path, path: &str, written: PathBuf) -> Result<Vec<Place>, Doubt> {
        let mut found = vec![Place {
            root: root_of(from),
            names: names(names_in(from), path),
            written,
        }];
        let parts: Vec<String> = path
            .split(slash)
            .filter(|name| !["", "."].contains(name))
            .map(str::to_owned)
            .collect();
        let climbs = parts.iter().rposition(|name| name == "..").unwrap_or(0);
        if cfg!(windows) || parts[..climbs].iter().all(|name| name == "..") {
            return Ok(found);
        }
        let text = joined(&found[0].root, &found[0].names);
        for Match { place, .. } in &*self.matching(from, &parts[..=climbs])? {
            let place = joined(place, &parts[climbs + 1..]);
            if place != text {
                found.push(Place {
                    root: root_of(&place),
                    names: names_in(&place),
                    written: found[0].written.clone(),
                });
            }
        }
        Ok(found)
    }

    /// [`Self::starts`], but for where a lookup fails.
    fn starts_of(&self, at: usize, used: Use, path: &str) -> Result<Option<Vec<Place>>, Doubt> {
        let here = self.from(at, used);
        let from_here = |rest: &str| -> Result<Vec<Place>, Doubt> {
            let mut found = Vec::new();
            for here in &here {
                found.extend(self.leads(here, rest, here.join(rest))?);
            }
            Ok(found)
        };
        let (drive, rest) = match start(path) {
            (Start::Network(_), _) => return Ok(None),
            (Start::Here, rest) => return Ok(Some(from_here(rest)?)),
            (Start::Root, rest) => {
                let mut roots: Vec<PathBuf> = here.iter().map(|here| root_of(here)).collect();
                roots.dedup();
                let mut found = Vec::new();
                for root in roots {
                    found.extend(self.leads(&root, rest, PathBuf::from(path))?);
                }
                // Nothing is above a root: it is the rest of a path (`"${dir}/../x"`).
                if leaves_its_folder(path) {
                    found.extend(from_here(rest.trim_start_matches(slash))?);
                }
                return Ok(Some(found));
            }
            (Start::Drive(drive) | Start::DriveFolder(drive), rest) => (drive, rest),
        };
        let root = PathBuf::from(format!("{drive}:\\"));
        match local(&root) {
            None if !self.makes_drives => return Ok(Some(Vec::new())),
            Some(true) => {}
            _ => return Ok(None),
        }
        let mut found = self.leads(&root, rest, PathBuf::from(path))?;
        if !rest.starts_with(slash) {
            let same = |here: &&&PathBuf| super::same_folder(&root_of(here), &root);
            let from = |here: &&PathBuf| Place {
                root: root.clone(),
                names: names(names_in(here), rest),
                written: here.join(rest),
            };
            found.extend(here.iter().filter(same).map(from));
            // In text `c:` is rarely a path (`fn f(c: char)`), and as one the folder it is in.
            if used == Use::Text && rest.is_empty() && found.len() > 1 {
                found.remove(0);
            }
        }
        Ok(Some(found))
    }

    /// Where `path` leads, links followed, and past how many: from the workspace on if it is in it.
    fn walk(&self, path: &Path) -> Result<Rc<(Option<PathBuf>, usize)>, Doubt> {
        self.lookups.once(&self.lookups.walks, path, || {
            let names = names_in(path);
            let (from, own) = match super::is_within(path, &self.root) {
                true => (self.root.clone(), names_in(&self.root).len()),
                false => (root_of(path), 0),
            };
            let mut links = 0;
            let found = walk(from, &names[own..].join("/"), &mut links)?;
            Ok((found, links))
        })
    }

    /// `path` once links are resolved: where nothing is there, its name in its folder's.
    fn resolve(&self, path: &Path) -> Result<Rc<Option<PathBuf>>, Doubt> {
        let missing = matches!(self.walk(path), Ok(found) if found.0.is_none());
        if let (true, Some(folder), Some(name)) = (missing, path.parent(), path.file_name()) {
            let folder = self.resolve(folder)?;
            return Ok(Rc::new((*folder).as_ref().map(|it| it.join(name))));
        }
        let look = || Ok(super::resolve(&self.workspace.root, path));
        self.lookups.once(&self.lookups.resolved, path, look)
    }

    /// [`matching`], each place looked up once.
    fn matching(&self, root: &Path, names: &[String]) -> Result<Rc<Vec<Match>>, Doubt> {
        let look = || matching(root, names);
        self.lookups
            .once(&self.lookups.matches, &joined(root, names), look)
    }

    /// Whether a `.proofkin` folder with profiles in it is anywhere below the places `names` lead to
    /// from `root`, as a `**` after them may find it.
    fn below(&self, root: &Path, names: &[String]) -> Result<bool, Doubt> {
        let found = self
            .lookups
            .once(&self.lookups.below, &joined(root, names), || {
                let from = matching(root, names)?;
                profiles_below(from.into_iter().map(|it| it.place).collect())
            })?;
        Ok(*found)
    }

    /// Whether something is where `names` lead from the root `root`: a file or folder, or the
    /// folder it would be in, unless that is the root itself.
    fn search(&self, root: &Path, names: &[String]) -> Result<bool, Doubt> {
        let sought = match names {
            [] => return Ok(true),
            [_] => names,
            [folders @ .., _] => folders,
        };
        Ok(!self.matching(root, sought)?.is_empty())
    }

    /// Whether a name in `root` starts with `start`.
    fn has_name(&self, root: &Path, start: &str) -> Result<bool, Doubt> {
        let start = start.to_lowercase();
        let list = self.list(root)?;
        let first = list.range(start.clone()..).next();
        Ok(first.is_some_and(|(name, _)| name.starts_with(&start)))
    }

    /// What each name in the folder `folder` is, in lowercase.
    fn list(&self, folder: &Path) -> Result<Rc<BTreeMap<String, Entry>>, Doubt> {
        self.lookups.once(&self.lookups.lists, folder, || {
            let mut list = BTreeMap::new();
            for (name, kind) in entries(folder)? {
                // Two names may differ only by case.
                list.entry(name.to_lowercase())
                    .and_modify(|it| *it = if *it == kind { kind } else { Entry::Link })
                    .or_insert(kind);
            }
            Ok(list)
        })
    }

    /// Whether something is at the full path `path` in the workspace, by the lists of the folders on
    /// its way, each read once whatever number of a script's words leads through it. `None` where
    /// they don't tell: outside the workspace, past a link, or for a name that a file system may know
    /// by another (`PROGRA~1`).
    fn in_lists(&self, path: &Path) -> Option<bool> {
        let names = names_in(path.strip_prefix(&self.root).ok()?);
        let usual = |name: &String| name.bytes().all(|c| (b' '..b'~').contains(&c));
        if !names.iter().all(usual) {
            return None;
        }
        let mut at = self.root.clone();
        for (n, name) in names.iter().enumerate() {
            if no_name(name) {
                return Some(false);
            }
            match self.list(&at).ok()?.get(&name.to_lowercase()) {
                None => return Some(false),
                Some(Entry::File) if n + 1 < names.len() => return Some(false),
                Some(Entry::Link) => return None,
                Some(_) => at = at.join(name),
            }
        }
        Some(true)
    }

    /// Whether a name in `root` starts with `name`, the only one of the word `path`, and may be what
    /// the command makes of it: one that goes on with `next`, where the scan ended the word
    /// (`C:\Program` of `C:\Program Files`), or any for an argument, which the shell may join to
    /// what comes next (`'C:\Us' + 'ers'`, `p=/et; cat ${p}c`). Not an escape such as `\n`
    /// ([`escapes`]).
    fn goes_on(
        &self,
        root: &Path,
        name: &str,
        path: &str,
        joinable: bool,
        next: Option<char>,
    ) -> Result<bool, Doubt> {
        let escape = cfg!(windows) && path.starts_with(slash) && escapes(name, next);
        if joinable && !escape && !path.ends_with(slash) && self.has_name(root, name)? {
            return Ok(true);
        }
        match next.filter(|c| *c == ' ' || "(){},;=&'`".contains(*c)) {
            Some(next) => self.has_name(root, &format!("{name}{next}")),
            None => Ok(false),
        }
    }

    /// Why the command is refused if it names more places than the check looks up.
    fn too_many(&self) -> Option<String> {
        self.lookups.too_many().then(|| TOO_MANY.to_owned())
    }

    /// Whether `path`, once links are resolved, is in the workspace or a folder reads may be in.
    fn allows(&self, path: &Path) -> bool {
        let folders = &self.workspace.readable;
        let real = self.resolve(path).ok();
        real.as_deref()
            .and_then(Option::as_ref)
            .is_some_and(|real| {
                real.starts_with(&self.workspace.root)
                    || folders.iter().any(|folder| real.starts_with(folder))
            })
    }

    /// Why the command is refused for where one of its words leads, or `None`. `spans` are its
    /// words and where each starts; a word in one of `skipped` is no path.
    pub(super) fn refusal(
        &self,
        spans: &[(usize, &str)],
        skipped: &[Range<usize>],
    ) -> Option<String> {
        let skips = |span: &Range<usize>| {
            skipped
                .iter()
                .chain(&self.shown)
                .any(|s| s.start < span.end && span.start < s.end)
        };
        spans
            .iter()
            .filter(|&&(at, word)| !skips(&(at..at + word.len())))
            .find_map(|&(at, word)| self.word(at, word))
            .or_else(|| {
                self.whole_words()
                    .iter()
                    .filter(|(span, _)| !skips(span))
                    .find_map(|(span, word)| self.judge(span, word, Use::Text, None))
            })
            .or_else(|| {
                [self.quoted_paths(), self.joined_texts()]
                    .concat()
                    .iter()
                    .filter(|(span, _)| !skips(span))
                    .find_map(|(span, path)| self.judge(span, path, Use::Argument, None))
            })
            .or_else(|| self.too_many())
    }

    /// The texts that PowerShell puts together from quoted ones, each where the first of them is:
    /// `'\W' + 'indows\win.ini'`. Only those that may lead out of the folder they count from, of
    /// which the scan has the parts.
    fn joined_texts(&self) -> Vec<(Range<usize>, String)> {
        let mut found: Vec<(Range<usize>, String)> = Vec::new();
        // Where the one before ends, if it is known.
        let mut before: Option<usize> = None;
        for string in self.strings.iter().filter(|_| cfg!(windows)) {
            let text = &self.text[string.clone()];
            let known = self.text[..string.start].ends_with('\'') || !text.contains('$');
            let added = before.is_some_and(|end| {
                let between = &self.text[end + 1..string.start - 1];
                between.trim_matches([' ', '\t']) == "+"
            });
            match found.last_mut() {
                Some((_, joined)) if known && added => joined.push_str(text),
                _ if known => found.push((string.clone(), text.to_owned())),
                _ => {}
            }
            before = known.then_some(string.end);
        }
        found.retain(|(first, joined)| {
            let leads = match start(joined).0 {
                Start::Here => joined.contains(".."),
                // A switch, as for a word.
                Start::Root => !joined.starts_with('/'),
                _ => true,
            };
            leads && joined.len() > first.len()
        });
        found
    }

    /// The quoted arguments with a blank in them whose `..` leads out of the folder they count from:
    /// `"../my files/x"`. The scan has only their words, in a string that holds more.
    fn quoted_paths(&self) -> Vec<(Range<usize>, String)> {
        let mut found = patterns::quoted_paths(self.text);
        found.retain(|(span, path)| {
            matches!(start(path).0, Start::Here | Start::DriveFolder(_))
                && leaves_its_folder(path)
                && !self.in_script(span.start)
        });
        found
    }

    /// Why the word at `at` is refused for where it leads.
    fn word(&self, at: usize, word: &str) -> Option<String> {
        let span = at..at + word.len();
        if NO_FILES.contains(&word)
            || word.starts_with('-')
            || self.only_escapes(at, word)
            || (cfg!(windows) && patterns::range_operator(self.text, &span, &self.strings))
        {
            return None;
        }
        let used = self.used(&span);
        let next = self.text[span.end..].chars().next();
        match url(word) {
            // The sandbox keeps the network off, not files.
            Some(Link::File(path)) => return self.judge(&span, &path, Use::Argument, next),
            Some(Link::Machine(_)) => return Some(self.outside(word)),
            Some(Link::Network) => return None,
            None => {}
        }
        if word.chars().all(slash) {
            let holds = |spans: &[Range<usize>]| spans.iter().any(|it| it.contains(&at));
            let no_path = match used {
                Use::Text => divides(self.text, &span) || separates(self.text, &span),
                Use::Argument if self.glued(at) => true,
                Use::Argument if self.runs_text => false,
                // PowerShell finds nothing by `\\` anywhere, but may put another text after it.
                Use::Argument if cfg!(windows) => {
                    takes_apart(self.text, &span) || (names_nothing(word) && holds(&self.regexes))
                }
                Use::Argument => word.len() > 1 && holds(&self.printed),
            };
            if no_path {
                return None;
            }
        }
        if !cfg!(windows) {
            // A list of paths, each judged by itself: `/a:/b`.
            let list = word.starts_with('/');
            let mut from = 0;
            return word
                .match_indices(":/")
                .filter(|_| list)
                .map(|(end, _)| end)
                .chain([word.len()])
                .find_map(|end| {
                    let path = &word[from..end];
                    from = end + 1;
                    self.judge(&span, path, used, next)
                });
        }
        // PowerShell's own name for the file system before a path: `FileSystem::C:\x`.
        static PROVIDER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)^(?:microsoft\.powershell\.core\\)?filesystem::").expect("valid regex")
        });
        if let Some(name) = PROVIDER.find(word).filter(|it| it.end() < word.len()) {
            return self.judge(&span, &word[name.end()..], used, next);
        }
        if used == Use::Argument {
            // `cd..` and `cd\` need no space.
            let glued = ["cd", "chdir"].iter().find_map(|name| {
                let (start, rest) = word.split_at_checked(name.len())?;
                let changes = start.eq_ignore_ascii_case(name);
                (changes && (rest.starts_with(slash) || rest.starts_with(".."))).then_some(rest)
            });
            if let Some(rest) = glued {
                return self.judge(&span, rest, used, next);
            }
        }
        if word.starts_with('/') {
            // A switch (`/s`), but for a folder to change to, another machine's and the rest of a
            // path (`"${dir}/../x"`).
            let before = self.text[..at].trim_end_matches([' ', '\t', '\'', '"']);
            let changes = named(before)
                .last()
                .filter(|(at, name)| at + name.len() == before.len())
                .is_some_and(|(_, name)| CHANGERS.contains(&name.to_lowercase().as_str()));
            let machine = matches!(start(word).0, Start::Network(_));
            let folder = changes && !word.eq_ignore_ascii_case("/d");
            if used == Use::Text || !(machine || folder || leaves_its_folder(word)) {
                return None;
            }
        }
        self.judge(&span, word, used, next)
    }

    /// The words of the command that its quotes and escapes split or join, which
    /// [`Self::refusal`] doesn't see whole: `'C:\My Files\x'`, `"\W"indows`. Only those that may
    /// lead out of the folder they count from.
    fn whole_words(&self) -> Vec<(Range<usize>, String)> {
        let text = self.text;
        let mut found = patterns::quoted_arguments(text);
        let quotes = ['\'', '"', '`', '^'];
        for run in RUN.find_iter(text) {
            let (span, run) = (run.range(), run.as_str());
            if run.contains(quotes) {
                found.push((span.clone(), run.replace(quotes, "")));
            }
            // Outside quotes, or in text that a shell runs, a POSIX shell drops an escape (`/e\tc`)
            // and the line end after it.
            let escapes = !cfg!(windows) && run.contains('\\');
            if escapes
                && (self.runs_text || !run.contains(quotes))
                && self.used(&span) == Use::Argument
            {
                let word = run.replace(quotes, "").replace("\\\n", "");
                found.push((span, word.replace('\\', "")));
            }
        }
        if !cfg!(windows) {
            let splits = |c: char| c.is_whitespace() || ";|&()<>".contains(c);
            for run in text.split(splits) {
                let at = run.as_ptr() as usize - text.as_ptr() as usize;
                let span = at..at + run.len();
                let makes = run.contains('{') || run.contains("$'");
                if makes && self.used(&span) == Use::Argument {
                    found.extend(made(run).into_iter().map(|word| (span.clone(), word)));
                }
            }
        }
        for quote in ['\'', '"'] {
            let mut open = None;
            for (at, c) in text.char_indices() {
                if c == '\n' {
                    open = None;
                } else if c == quote {
                    if let Some(start) = open {
                        found.push((start..at, text[start..at].to_owned()));
                    }
                    open = Some(at + 1);
                }
            }
        }
        found.retain_mut(|(_, word)| {
            *word = word.trim().to_owned();
            let leads = !matches!(start(word), (Start::Here, _)) || word.contains("..");
            let only_slashes = word.chars().all(slash);
            leads
                && !only_slashes
                && !word.contains("://")
                && !word.starts_with(['-', '\n'])
                && !(cfg!(windows) && word.starts_with('/'))
        });
        found
    }

    /// Why `word`, at `span` in the command, is refused for where it leads: something is there
    /// outside the workspace, no one can tell, or an argument's `..` leads out. `next` is what
    /// comes after it in the command, where a name with a space may go on.
    fn judge(
        &self,
        span: &Range<usize>,
        word: &str,
        used: Use,
        next: Option<char>,
    ) -> Option<String> {
        let at = span.start;
        let path = self.expanded(word);
        let in_temp = path != word;
        let path = self.filled(span, &path).unwrap_or(path);
        let path = self.led(span, &path);
        if used == Use::Argument && self.unset(span, path) {
            return Some(self.outside(word));
        }
        let path = match start(path) {
            (Start::Network(rest), _) if used == Use::Text && !self.names_machine(at, rest) => {
                &path[path.len() - rest.len() - 1..]
            }
            (Start::Root, _) if used == Use::Text && cfg!(windows) => {
                let rest = path.trim_start_matches(slash);
                &path[path.len() - rest.len() - 1..]
            }
            _ => path,
        };
        let root = matches!(start(path).0, Start::Root);
        let only = path.trim_matches(slash);
        let any_name = wild(only)
            || (!only.is_empty() && only.chars().all(|c| c == '.'))
            || path.starts_with("\\$");
        let code = path.starts_with('\\') || only.starts_with(['*', '?', '[', '.']);
        if used == Use::Text && root && any_name && code && !only.contains(slash) {
            // `\w*`, `\..` or `\$x` in a regex, `/*` in code. Not `/et*`.
            return None;
        }
        if path.starts_with(r"\??\") && cfg!(windows) {
            return Some(self.outside(word));
        }
        let Some(starts) = self.starts(at, used, path) else {
            return self.too_many().or_else(|| Some(self.outside(word)));
        };
        let from_here = in_temp || matches!(start(path).0, Start::Here | Start::DriveFolder(_));
        let climbs = (from_here && path.split(slash).any(|name| name == ".."))
            || (root && leaves_its_folder(path));
        let last = path.rsplit(slash).next().unwrap_or_default();
        // From a root, a variable after what the scan ended is a name in the folder that leads to.
        let joins = root && [used, self.used(span)].contains(&Use::Argument) && self.glued(at);
        starts.iter().find_map(|from| {
            let (root, names) = (&from.root, &from.names);
            let place = joined(root, names);
            let secret = || Some(format!("{word} may contain credentials"));
            // What is in the workspace by its path is in it where no link is on the way.
            if !path.split(slash).any(|name| name == "..")
                && self.in_lists(&place).is_some()
                && let Ok(rel) = place.strip_prefix(&self.root)
            {
                let profile = self.workspace.in_profile(&self.workspace.root.join(rel));
                let sensitive = super::is_sensitive(rel) || super::is_sensitive(Path::new(last));
                let refused = (profile || sensitive) && !self.workspace.holds_output(&place);
                return refused.then(secret).flatten();
            }
            if let Err(doubt) = self.walk(&place) {
                return Some(self.doubted(word, &doubt));
            }
            if self.workspace.holds_output(&place) {
                return None;
            }
            let resolved = match self.resolve(&place) {
                Ok(resolved) => resolved,
                Err(doubt) => return Some(self.doubted(word, &doubt)),
            };
            let resolved = resolved.as_ref().as_ref();
            let within = resolved.and_then(|real| {
                std::iter::once(&self.workspace.root)
                    .chain(&self.workspace.readable)
                    .find_map(|folder| real.strip_prefix(folder).ok())
            });
            let profile = resolved.is_some_and(|real| self.workspace.in_profile(real));
            if let Some(rel) = within {
                let sensitive = super::is_sensitive(rel) || super::is_sensitive(Path::new(last));
                return (profile || sensitive).then(secret).flatten();
            }
            if self.workspace.is_program(&from.written.to_string_lossy()) {
                return None;
            }
            // A link in the workspace that leads out is there.
            let link = super::is_within(&place, &self.root);
            if link || (climbs && used == Use::Argument) {
                return Some(self.outside(word));
            }
            let known = match joins {
                true => names.clone(),
                false => self.known(span, path, used, next, names),
            };
            let joinable = used == Use::Argument && !joins;
            match self.search(root, &known).and_then(|there| {
                let goes_on = || self.goes_on(root, &known[0], path, joinable, next);
                Ok(there || (known.len() == 1 && goes_on()?))
            }) {
                Ok(true) => Some(self.outside(word)),
                Ok(false) if profile || super::is_sensitive(&place) => secret(),
                Ok(false) => None,
                Err(doubt) => Some(self.doubted(word, &doubt)),
            }
        })
    }

    /// Why `word` is refused where no one can tell what is there.
    fn doubted(&self, word: &str, doubt: &Doubt) -> String {
        match doubt {
            Doubt::Network => self.outside(word),
            Doubt::Unknown(error) => self.unknown(word, error),
            Doubt::TooMany => TOO_MANY.to_owned(),
        }
    }

    /// Whether `rest`, what follows the `\\` of a word at `at` in text, names another machine and
    /// a folder on it, or a device, rather than an escape (`\\s+\.`, or in a script `\\n\\n`).
    fn names_machine(&self, at: usize, rest: &str) -> bool {
        let Some((host, more)) = rest.split_once(slash) else {
            return false;
        };
        if ["?", "."].contains(&host) {
            return true;
        }
        let names = |c: char| !(c.is_whitespace() || "+*?[]^|<>\"'".contains(c));
        let doubled = more.strip_prefix(slash);
        let script = self.in_script(at);
        let one_letter = |text: &str| {
            let mut chars = text.chars();
            chars.next().is_some() && !chars.next().is_some_and(char::is_alphanumeric)
        };
        let escapes = script && doubled.is_some_and(|more| host.len() == 1 || one_letter(more));
        host.chars().all(names) && !escapes
    }

    fn outside(&self, word: &str) -> String {
        format!(
            "{word} is outside the workspace {}: name files in the workspace (your temp folder is \
             {TEMP_DIR})",
            self.root.display()
        )
    }

    fn unknown(&self, word: &str, error: &str) -> String {
        format!(
            "{}, or may be: Proofkin can't look there ({error})",
            self.outside(word)
        )
    }

    /// Why `path`, which the Copilot CLI lists as one the command may read or write, is refused:
    /// from where the command names it, or from any folder the command may be in. Not one of the
    /// command's `words`, which [`Self::refusal`] judges, but for one it takes for a switch. To
    /// PowerShell two or more slashes are neither: `Select-String '///'` looks for a comment. To a
    /// POSIX shell they are the root.
    pub(super) fn listed(&self, path: &str, words: &[&str]) -> Option<String> {
        let nothing = cfg!(windows) && names_nothing(path);
        let switch = cfg!(windows) && path.starts_with('/');
        if path.is_empty() || nothing || (words.contains(&path) && !switch) {
            return None;
        }
        let found = self.text.find(path);
        let len = found.map_or(0, |_| path.len());
        let places = match (found, &self.folders) {
            (Some(at), _) => vec![at],
            (None, Folders::Known(moves)) => moves.iter().map(|&(at, _)| at).collect(),
            (None, Folders::Unknown(_)) => vec![0],
        };
        // The CLI may resolve a path in the workspace to the form Windows also writes it in
        // (`\\?\C:\x`), which `judge` takes for a device's.
        let verbatim = plain(Path::new(path));
        let own = !path.contains("..") && super::is_within(&verbatim, &self.root);
        let verbatim = verbatim.to_string_lossy();
        let path = if own { &*verbatim } else { path };
        places
            .into_iter()
            .find_map(|at| self.judge(&(at..at + len), path, Use::Argument, None))
            .or_else(|| self.too_many())
    }
}

/// The words that a POSIX shell may make of `word`, as far as [`MOST_LISTS`] of them: one for each
/// name of a list (`.{.,x}/y`), with the text a variable may get (`${x:-..}/y`), the folder above
/// for `${PWD%/*}`, and the characters that `$'\x2e'` names.
fn made(word: &str) -> Vec<String> {
    let character = |found: &Captures<'_>| {
        let code = match found.get(1) {
            Some(hex) => u8::from_str_radix(hex.as_str(), 16),
            None => u8::from_str_radix(&found[2], 8),
        };
        code.map_or_else(|_| String::new(), |code| char::from(code).to_string())
    };
    let named = match word.contains("$'") {
        true => NUMBERED.replace_all(word, character).replace("$'", ""),
        false => word.to_owned(),
    };
    let bare = named.replace(['\'', '"'], "").replace("${PWD%/*}", "..");
    let mut left = vec![DEFAULT.replace_all(&bare, "$1").into_owned()];
    let mut made = Vec::new();
    for _ in 0..MOST_LISTS {
        let Some(next) = left.pop() else { break };
        let Some(list) = LIST.find(&next).map(|list| list.range()) else {
            made.push(next);
            continue;
        };
        let (before, after) = (&next[..list.start], &next[list.end..]);
        let names = next[list.start + 1..list.end - 1].split(',');
        let room = MOST_LISTS - left.len();
        left.extend(names.take(room).map(|name| [before, name, after].concat()));
    }
    made
}

/// The names of the absolute path `path`, from its root.
fn names_in(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

fn joined(root: &Path, names: &[String]) -> PathBuf {
    names
        .iter()
        .fold(root.to_path_buf(), |path, name| path.join(name))
}

/// `text` with `${env:TEMP}` and the like written without their braces, where a separator of the
/// scan would end the word.
pub(super) fn without_temp_braces(text: &str) -> std::borrow::Cow<'_, str> {
    TEMP_IN_BRACES.replace_all(text, "$$${1}${2}")
}

/// Whether finding the program at `path`, as a command names it, contacts no other machine.
pub(super) fn stays_here(root: &Path, path: &str) -> bool {
    let root = plain(root);
    let (from, names) = match start(path) {
        (Start::Network(_), _) => return false,
        (Start::Here, names) => (root, names),
        (Start::Root, names) => (root_of(&root), names),
        (Start::Drive(drive) | Start::DriveFolder(drive), names) => {
            let drive = PathBuf::from(format!("{drive}:\\"));
            if local(&drive) != Some(true) {
                return false;
            }
            (drive, names)
        }
    };
    walk(from, names, &mut 0).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines of a here-string that has `words` words, each twice and with `before` in front.
    fn script(before: &str, words: usize) -> String {
        (0..words)
            .map(|n| format!("({before}word{n}) {{ {before}word{n} }}\n"))
            .collect()
    }

    /// How many places the check of `text`, which it lets run, looks up.
    fn lookups(workspace: &Workspace, text: &str) -> usize {
        let places = Places::new(workspace, text);
        let words = super::super::command_words(text);
        assert_eq!(places.refusal(&words, &[]), None);
        places.lookups.count.get()
    }

    /// #4822: where no one can tell which folder a command goes to, a long text in it has each of
    /// its places looked up once, and one with too many of them is refused for that.
    #[test]
    fn a_long_text_in_a_command_has_each_place_looked_up_once() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["src", "ui"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let workspace = Workspace::new(dir.path()).unwrap();
        let command = |script: &str| match cfg!(windows) {
            true => format!("cd $dir; ls src, ui; @'\n{script}'@ | Set-Content a.txt; .\\b"),
            false => format!("cd $dir; ls src ui; cat > a.txt <<'EOF'\n{script}EOF\n./b"),
        };
        let count = |text: &str| lookups(&workspace, text);
        // A name below a folder that is there needs a look of its own.
        let few = count(&command(&script("src/../", 100)));
        let more = count(&command(&script("src/../", 1_100)));
        // One in each of the three folders the command may be in.
        assert_eq!(more - few, 1_000 * 3);

        let long = command(&script("src/../", MOST_LOOKUPS));
        assert_eq!(workspace.check_command(&long).as_deref(), Some(TOO_MANY));
    }

    /// #4926: a variable whose value comes through more than [`MOST_VARIABLES`] others may have none,
    /// as asking each for the one before would overflow the stack.
    #[test]
    fn a_long_chain_of_variables_may_leave_the_last_without_a_value() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        let secret = plain(dir.path()).join("secret.txt");
        std::fs::write(&secret, "x").unwrap();
        let workspace = Workspace::new(&root).unwrap();
        // From the root of its drive.
        let secret = secret.to_string_lossy();
        let secret = &secret[secret.find(slash).unwrap()..];
        let (sign, read) = if cfg!(windows) {
            ("$", "gc")
        } else {
            ("", "cat")
        };
        let refusal = |length: usize| {
            let sets: String = (1..length)
                .map(|n| format!("; {sign}v{n}=$v{}", n - 1))
                .collect();
            let last = length - 1;
            workspace.check_command(&format!("{sign}v0='a'{sets}; {read} $v{last}{secret}"))
        };
        assert_eq!(refusal(20), None);
        let why = refusal(3_000).unwrap_or_default();
        assert!(why.contains("is outside the workspace"), "{why}");
    }

    /// #4926: a script's words that start with no name in a folder the command may be in need no
    /// look each, after a `cd` or where no one can tell the folder, so a long script runs. What a
    /// word leads to is still looked at, and a credential file is refused though it isn't there.
    #[test]
    fn plain_words_of_a_long_script_add_no_lookups() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        for folder in ["src", "ui"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        super::super::tests::link_dir(&outside, &root.join("ui").join("link"));
        let workspace = Workspace::new(&root).unwrap();
        for changes in ["cd ui", "cd $dir; ls src, ui"] {
            let command = |script: &str| match cfg!(windows) {
                true => format!("{changes}; @'\n{script}'@ | python -"),
                false => format!("{changes}; python - <<'EOF'\n{script}EOF\n"),
            };
            let long = script("", MOST_LOOKUPS * 2);
            let few = lookups(&workspace, &command(&script("", 10)));
            assert_eq!(lookups(&workspace, &command(&long)), few, "{changes}");
            assert_eq!(workspace.check_command(&command(&long)), None);
            for word in ["link/x", "nothing/.env"] {
                let why = workspace.check_command(&command(&format!("{long}{word}\n")));
                assert!(why.is_some(), "{changes}: {word}");
            }
        }
    }

    /// #4926: an argument of the shell's and the step's own temp folder are values, and nothing or
    /// another variable may be none.
    #[test]
    fn an_argument_or_the_temp_folder_is_no_empty_value() {
        // Which other variable has a value, as `Places::has` says where none is the command's own.
        let empty = |text: &str, ps: bool| {
            let has = |from: &str, _: usize| match from.starts_with(|c: char| c.is_ascii_digit()) {
                true => !ps && !gives_arguments(text),
                false => !sets_temp(text) && in_temp(&format!("${from}"), ps) == Some(""),
            };
            emptied(text, "d", ps, true, &has)
        };
        for (text, ps) in [
            (r#"d="$1"; mkdir $d/bin"#, false),
            ("d=$1; mkdir $d/bin", false),
            (r#"set -eu; d="${2}"; mkdir $d/bin"#, false),
            (r#"d="$1$x"; mkdir $d/bin"#, false),
            ("d=$TMPDIR; mkdir $d/bin", false),
            (r#"d="$TMPDIR"; mkdir $d/bin"#, false),
            ("d=${x:-build}; mkdir $d/bin", false),
            ("d=$(mktemp -d); mkdir $d/bin", false),
            ("d=`pwd`; mkdir $d/bin", false),
            ("d=src/$(x); mkdir $d/bin", false),
            (r"$d = $env:TEMP; mkdir $d\bin", true),
            (r#"$d = "a$(x)"; mkdir $d\bin"#, true),
            // What only reads it, or sets another.
            ("d=a; mapfile -t x < $d/y; mkdir $d/bin", false),
            ("d=a; printf -v x '%s' $d; mkdir $d/bin", false),
            (r"$d = 'a'; Set-Variable x $d; mkdir $d\bin", true),
            (r"$d = 'a'; rg -v d; mkdir $d\bin", true),
        ] {
            assert!(!empty(text, ps), "{text}");
        }
        for (text, ps) in [
            ("d=; mkdir $d/bin", false),
            (r#"d=""; mkdir $d/bin"#, false),
            ("d=$x; mkdir $d/bin", false),
            (r#"d="$1"; d=; mkdir $d/bin"#, false),
            (r#"d="$y$x"; mkdir $d/bin"#, false),
            ("shift; d=$1; mkdir $d/bin", false),
            ("set --; d=$1; mkdir $d/bin", false),
            ("TMPDIR=; d=$TMPDIR; mkdir $d/bin", false),
            ("unset TMPDIR; d=$TMPDIR; mkdir $d/bin", false),
            ("d=$tmp; mkdir $d/bin", false),
            (r"$d = $1; mkdir $d\bin", true),
            (r"$env:TEMP = ''; $d = $env:TEMP; mkdir $d\bin", true),
            // A part of another's may be nothing, whatever that one is.
            ("d=${1%/*}; mkdir $d/bin", false),
            ("d=${x:-}; mkdir $d/bin", false),
            ("d=$@; mkdir $d/bin", false),
            (r"$d = $x.y; mkdir $d\bin", true),
            (r"$d = $args[0]; mkdir $d\bin", true),
            // So may what a command prints.
            ("d=$(true); mkdir $d/bin", false),
            (r#"d="`x`"; mkdir $d/bin"#, false),
            ("d=${x:-$(y)}; mkdir $d/bin", false),
            ("mktemp() { :; }; d=$(mktemp -d); mkdir $d/bin", false),
            (r"$d = gc a.txt; mkdir $d\bin", true),
            (r#"$d = "$(x)"; mkdir $d\bin"#, true),
            (r"$d = $env:TEMP.Trim('a'); mkdir $d\bin", true),
            // One that the command clears has none, whatever names it.
            (r"$d = 'a'; Clear-Variable d; mkdir $d\bin", true),
            (r"$d = 'a'; Remove-Variable -Name d; mkdir $d\bin", true),
            (r"$d = 'a'; clv *; mkdir $d\bin", true),
            (r"$d = 'a'; rv d; mkdir $d\bin", true),
            (r"$d = 'a'; Remove-Item variable:d; mkdir $d\bin", true),
            // What a command that is given its name sets it to may be nothing.
            ("d=a; printf -v d ''; mkdir $d/bin", false),
            ("d=a; printf -v 'd' ''; mkdir $d/bin", false),
            ("d=a; mapfile -t d < x; mkdir $d/bin", false),
            ("d=a; readarray d < x; mkdir $d/bin", false),
            (r"$d = 'a'; Set-Variable d ''; mkdir $d\bin", true),
            (r"$d = 'a'; sv -Name d -Value ''; mkdir $d\bin", true),
            (r"$d = 'a'; New-Variable d '' -Force; mkdir $d\bin", true),
            (r"$d = 'a'; nv 'd' '' -Force; mkdir $d\bin", true),
            (r"$d = 'a'; x -OutVariable d; mkdir $d\bin", true),
            (r"$d = 'a'; x -ov:d; mkdir $d\bin", true),
        ] {
            assert!(empty(text, ps), "{text}");
        }
    }

    /// #4926: a variable has a value where every branch gives it one, a test that it has none does,
    /// or a counter or a parameter's default. Not where one of them may not, nor for a plain
    /// assignment's sake alone.
    #[test]
    fn a_variable_has_a_value_where_every_branch_gives_it_one() {
        let gives = |text: &str, ps: bool, plain: bool| {
            let command = Command {
                text,
                ps,
                runs_text: false,
                bodies: bodies(text).into(),
                unsure: None,
            };
            let at = text.rfind("$d").unwrap();
            Scan::new(command, "d", 0, plain).set_at(at)
        };
        for (text, ps) in [
            ("if a; then d=a; else d=b; fi; ls $d/bin", false),
            (
                "if a\nthen d=a\nelif b\nthen d=b\nelse d=c\nfi\nls $d/bin",
                false,
            ),
            ("case $x in a) d=a;; *) d=b;; esac; ls $d/bin", false),
            (r#"[ -n "$d" ] || d=$(mktemp -d); ls $d/bin"#, false),
            (r#"[ -z "$d" ] && d=a; ls $d/bin"#, false),
            (r#"[ -n "${d:-}" ] || d=a; ls $d/bin"#, false),
            ("[[ -n $d ]] || d=a; ls $d/bin", false),
            ("for ((d=0; d<3; d++)); do ls $d/bin; done", false),
            (r"if ($x) { $d = 'a' } else { $d = 'b' }; gc $d\src", true),
            (
                "if ($x) {\n  $d = 'a'\n}\nelse {\n  $d = 'b'\n}\ngc $d\\src",
                true,
            ),
            (
                r#"switch ("$x") { 1 { $d = 'a' } default { $d = 'b' } }; gc $d\src"#,
                true,
            ),
            (
                r"switch -Regex ($env:X) { a { $d = 'a' } default { $d = 'b' } }; gc $d\src",
                true,
            ),
            (r"for ($d=0; $d -lt 3; $d++) { gc $d\src }", true),
            (
                r"switch ('x') { x { $d = 'a'; break } default { $d = 'b' } }; gc $d\src",
                true,
            ),
            (r"param($d = 'a'); gc $d\src", true),
        ] {
            assert!(gives(text, ps, false), "{text}");
            assert!(!gives(text, ps, true), "{text}");
        }
        for (text, ps) in [
            ("if a; then d=a; fi; ls $d/bin", false),
            ("if a; then d=a; elif b; then d=b; fi; ls $d/bin", false),
            ("if a; then d=a; else e=b; fi; ls $d/bin", false),
            ("case $x in a) d=a;; b) d=b;; esac; ls $d/bin", false),
            ("[ -n $d ] || d=a; ls $d/bin", false),
            (r#"[ -n "$e" ] || d=a; ls $d/bin"#, false),
            (r#"[ -n "$d-" ] || d=a; ls $d/bin"#, false),
            (r#"[ -n "$d:-" ] || d=a; ls $d/bin"#, false),
            (
                r"switch ('x') { x { break; $d = 'a' } default { $d = 'b' } }; gc $d\src",
                true,
            ),
            (
                r"switch ('x') { x { if ($y) { continue } $d = 'a' } default { $d = 'b' } }; gc $d\src",
                true,
            ),
            (
                r"switch ('x') { x { if ($y) { } break; $d = 'a' } default { $d = 'b' } }; gc $d\src",
                true,
            ),
            (r#"[ -n "$d" ] && d=a; ls $d/bin"#, false),
            ("a || d=a; ls $d/bin", false),
            ("cd a && d=a; ls $d/bin", false),
            ("for ((e=0; e<3; e++)); do ls $d/bin; done", false),
            (r"if ($x) { $d = 'a' }; gc $d\src", true),
            (
                r"if ($x) { $d = 'a' } elseif ($y) { $d = 'b' }; gc $d\src",
                true,
            ),
            (r#"switch ("$x") { 1 { $d = 'a' } }; gc $d\src"#, true),
            (r"switch (@()) { default { $d = 'a' } }; gc $d\src", true),
            (r"switch ($x) { default { $d = 'a' } }; gc $d\src", true),
            (r"param($d); gc $d\src", true),
        ] {
            assert!(!gives(text, ps, false), "{text}");
        }
        // `$'...'` ends at its own quote, whatever `$` is in it.
        for text in [
            "echo $'cost $5'; d=a; ls $d/lib",
            r"echo $'it\'s'; d=a; ls $d/lib",
        ] {
            assert!(gives(text, false, true), "{text}");
        }
        assert!(!gives(r"echo $'x\'; d=a; ls $d/lib", false, false));
    }

    /// #4926: a quoted backslash is what an expression takes a text apart by, or the drive's root
    /// where a command takes it: PowerShell hands `rg x -replace '\'` three arguments.
    #[test]
    fn a_backslash_takes_a_text_apart_only_in_an_expression() {
        let apart = |text: &str| {
            let at = text.rfind(r"'\").unwrap() + 1;
            let rest = &text[at..];
            takes_apart(
                text,
                &(at..at + rest.len() - rest.trim_start_matches('\\').len()),
            )
        };
        for text in [
            r"$x -replace '\\','/'",
            r"$y = $x.Trim() -replace 'a','b' -replace '\\','/'",
            r"ls | % { $_.FullName -replace '\\','/' }",
            r"Write-Host ((gc a.txt) -split '\\')",
            r"[string]$x -split '\\'",
            r"return $x -split '\\'",
            r"$x.Replace('\','/')",
            r"node x.js $x.Replace('\','/')",
            r"Write-Host (gc a.txt).Split('\')",
            r"$y = 'a/b'.Split('\')",
            r"$x.Replace((Get-Location).Path + '\','')",
            r"$x.Split($a + 'b' + '\')",
            r"$x -replace [regex]::Escape((Get-Location).Path + '\'), ''",
            r"$x -split [Regex]::Escape('\')",
        ] {
            assert!(apart(text), "{text}");
        }
        for text in [
            r"gc '\'",
            r"rg x -replace '\'",
            r"rg $x -split '\'",
            r"$y = rg $x -split '\'",
            r"& $rg $x -split '\'",
            r"rg (gc a.txt) -replace '\'",
            r"ls (-split '\')",
            r"ls a.Split('\')",
            r"ls 'a'.Split('\')",
            r"ls $x.Replace('a','\')",
            r"ls ($x + '\')",
            r"ls a.Replace($x + '\','')",
            r"ls $x.Replace('a', $y + '\')",
            r"$x.Insert(0, $y + '\')",
            r"ls ([regex]::Escape($x + '\'))",
            r"rg x -replace [regex]::Escape('\')",
        ] {
            assert!(!apart(text), "{text}");
        }
    }

    /// #4926: PowerShell joins quoted texts to one path, whose first part may look like an escape.
    #[cfg(windows)]
    #[test]
    fn quoted_texts_that_powershell_joins_are_read_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        for (text, joined) in [
            (r"gc ('\W' + 'indows\win.ini')", r"\Windows\win.ini"),
            (r"gc ('\s' +'r' + 'c\x')", r"\src\x"),
            (r"gc ('\\server' + '\share\x')", r"\\server\share\x"),
            (r"gc ('.' + '.\x')", r"..\x"),
        ] {
            let places = Places::new(&workspace, text);
            let found = places.joined_texts();
            let found: Vec<_> = found.iter().map(|(_, it)| it.as_str()).collect();
            assert_eq!(found, [joined], "{text}");
        }
        let apart = r"gc '\W'; gc 'indows\win.ini'; echo 'a' + 'b'";
        assert_eq!(Places::new(&workspace, apart).joined_texts(), []);
    }

    /// #4926: a quoted `/` that a script splits, joins or compares by is no path, and one that it
    /// may open or list is.
    #[test]
    fn a_slash_that_a_script_works_with_is_no_path() {
        let separates = |text: &str| {
            let at = text.find("'/").or(text.find("\"/")).unwrap() + 1;
            let len = text[at..].find(['\'', '"']).unwrap();
            separates(text, &(at..at + len))
        };
        for text in [
            "s.split('/')",
            r#"s.rsplit("/", 1)"#,
            "s.replace('/', '-')",
            r"s.replace('\\', '/')",
            "'/'.join(names)",
            "names.join('/')",
            "s.startswith('//')",
            "if c == '/':",
            "if (c !== '/') {}",
        ] {
            assert!(separates(text), "{text}");
        }
        for text in [
            "os.listdir('/')",
            "open('/')",
            "os.path.join('/', 'etc')",
            "path.join('/')",
            "os.replace('/', 'x')",
            "x = '/'",
            "print('/')",
        ] {
            assert!(!separates(text), "{text}");
        }
    }

    /// #4926: only the letters of a regex's escapes and a character's are escapes.
    #[test]
    fn only_the_letters_of_regexes_and_line_ends_are_escapes() {
        for (name, next) in [
            ("n", None),
            ("r", Some('\'')),
            ("W", Some('\'')),
            ("0", None),
            ("p", Some('{')),
            ("k", Some('<')),
        ] {
            assert!(escapes(name, next), "{name}");
        }
        for (name, next) in [
            ("U", Some('\'')),
            ("U", Some('{')),
            ("P", Some('\'')),
            ("p", None),
            ("k", Some(' ')),
            ("e\u{301}", None),
            ("nt", None),
            ("", None),
        ] {
            assert!(!escapes(name, next), "{name}");
        }
    }

    /// #4926: a variable's text is known where the command gives it once, as written, and nothing
    /// else may change it.
    #[test]
    fn a_variables_text_is_known_only_where_one_assignment_writes_it() {
        for (text, ps, value) in [
            (r"$ui='ui'; node $ui\..\x.js", true, "ui"),
            ("$UI = \"my ui\"\nnode $ui\\..\\x.js", true, "my ui"),
            ("ui=ui; node $ui/../x.js", false, "ui"),
            ("ui='a/b' && node $ui/../x.js", false, "a/b"),
            // An option of its name, and arithmetic that only reads it.
            ("ui=ui; x --ui; node $ui/../x.js", false, "ui"),
            ("ui=ui; (( $ui == 1 )); node $ui/../x.js", false, "ui"),
            ("ui=ui; (( ui <= 1 )); node $ui/../x.js", false, "ui"),
        ] {
            assert_eq!(literal_value(text, "ui", ps), Some(value), "{text}");
        }
        for (text, ps) in [
            (r"$ui='ui'; $ui='..'; node $ui\..\x.js", true),
            (r"$ui='ui'; $ui += '\..'; node $ui\..\x.js", true),
            (r"$ui='ui'; $ui, $b = '..', 1; node $ui\..\x.js", true),
            (r"$ui='ui'; ($b, $ui) = 1, '..'; node $ui\..\x.js", true),
            (r"$ui='ui'; $script:ui='..'; node $ui\..\x.js", true),
            (r"$ui='ui'; sv ui ..; node $ui\..\x.js", true),
            (r"$ui='ui'; gi . -OutVariable ui; node $ui\..\x.js", true),
            (r"$ui='ui' + $x; node $ui\..\x.js", true),
            (r#"$ui="$x"; node $ui\..\x.js"#, true),
            (r"$ui=$x; node $ui\..\x.js", true),
            (r"[IO.FileInfo]$ui='ui'; node $ui\..\x.js", true),
            (r"foreach ($ui in $x) { }; $ui='ui'; node $ui\..\x.js", true),
            ("ui=ui; ui=..; node $ui/../x.js", false),
            ("ui=ui; ui+=/..; node $ui/../x.js", false),
            ("ui=ui; read ui < x; node $ui/../x.js", false),
            ("ui=ui; . ./x; node $ui/../x.js", false),
            ("ui=~; node $ui/../x.js", false),
            ("ui=ui\"$x\"; node $ui/../x.js", false),
            ("ui=$(x); node $ui/../x.js", false),
            ("ui=ui node $ui/../x.js", false),
            ("ui=ui; u\\\ni=.; node $ui/../x.js", false),
            ("$ui='ui'; $ui `\n= '.'; node $ui\\..\\x.js", true),
            ("ui=ui; (( ui = 0 )); node $ui/../x.js", false),
            ("ui=ui; ((ui++)); node $ui/../x.js", false),
            ("ui=ui; (( -- ui )); node $ui/../x.js", false),
            ("ui=ui; x $((ui *= 2)); node $ui/../x.js", false),
            ("ui=ui; x $[ui <<= 2]; node $ui/../x.js", false),
            ("ui=ui; x ${a[ui++]}; node $ui/../x.js", false),
        ] {
            assert_eq!(literal_value(text, "ui", ps), None, "{text}");
        }
    }
}
