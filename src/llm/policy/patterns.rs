//! The words of a shell command that hold a regex pattern rather than a path it reads, for
//! [`super::Workspace::check_command`] (#3220): on Windows a pattern such as `\s+` reads as a
//! path from the drive's root, outside every workspace.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// PowerShell's operators whose right operand is a regex.
pub(super) const OPERATORS: &[&str] = &[
    "-replace",
    "-creplace",
    "-ireplace",
    "-match",
    "-cmatch",
    "-imatch",
    "-notmatch",
    "-cnotmatch",
    "-inotmatch",
    "-split",
    "-csplit",
    "-isplit",
];

/// PowerShell's assignments, which an expression may start with (`$y = $x -replace ...`).
const ASSIGNMENTS: &[&str] = &["=", "+=", "-=", "*=", "/=", "%=", "??="];

/// The commands whose pattern [`spans`] finds.
const SEARCHES: &[&str] = &["rg", "grep", "findstr", "select-string", "sls"];

/// The commands that run code they read or are given, which may define any command (`. ./x.ps1`
/// with `function rg`).
const LOADERS: &[&str] = &[
    ".",
    "source",
    "import-module",
    "ipmo",
    "invoke-expression",
    "iex",
    "eval",
];

/// PowerShell's commands that define an alias.
const ALIASERS: &[&str] = &["set-alias", "sal", "new-alias", "nal"];

/// What a POSIX shell takes before a command's name.
const BEFORE_COMMANDS: &[&str] = &[
    "!", "builtin", "command", "do", "elif", "else", "if", "then", "time", "until", "while",
];

/// PowerShell's keywords and commands that run the `{ ... }` after them in PowerShell.
const BLOCK_RUNNERS: &[&str] = &[
    "%",
    "?",
    "foreach-object",
    "where-object",
    "foreach",
    "where",
    "else",
    "try",
    "finally",
    "do",
];

/// What ends a part of a command that runs as a command of its own, or a redirection's target.
const BOUNDARIES: &str = ";|&(){}<>\n\r";

/// Curly quotes, which PowerShell reads as quotes too.
pub(super) const CURLY_QUOTES: [char; 8] = [
    '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}', '\u{201C}', '\u{201D}', '\u{201E}', '\u{201F}',
];

/// rg's short options that take a value. Only those: an option counted here that takes none
/// would move the pattern's place, and a file it reads could pass for the pattern.
const RG_SHORT: &str = "ABCEMTdefgjmrt";

/// rg's long options that take a value, as [`RG_SHORT`]. One missing here would make its value
/// the pattern (`--hostname-bin`'s program).
const RG_LONG: &[&str] = &[
    "after-context",
    "before-context",
    "color",
    "colors",
    "context",
    "context-separator",
    "dfa-size-limit",
    "encoding",
    "engine",
    "field-context-separator",
    "field-match-separator",
    "file",
    "generate",
    "glob",
    "hostname-bin",
    "hyperlink-format",
    "iglob",
    "ignore-file",
    "max-columns",
    "max-count",
    "max-depth",
    "max-filesize",
    "maxdepth",
    "path-separator",
    "pre",
    "pre-glob",
    "regex-size-limit",
    "regexp",
    "replace",
    "sort",
    "sortr",
    "threads",
    "type",
    "type-add",
    "type-clear",
    "type-not",
];

/// grep's short options that take a value, in GNU's grep and BSD's alike (not `-C`, whose
/// value BSD's grep may leave out), as [`RG_SHORT`].
const GREP_SHORT: &str = "ABDdefm";

/// grep's long options that take a value, as [`GREP_SHORT`].
const GREP_LONG: &[&str] = &[
    "after-context",
    "before-context",
    "binary-files",
    "devices",
    "directories",
    "exclude",
    "exclude-dir",
    "exclude-from",
    "file",
    "group-separator",
    "include",
    "label",
    "max-count",
    "regexp",
];

/// git's own options, before its subcommand, that take a value apart from them.
const GIT_VALUES: &[&str] = &[
    "-C",
    "-c",
    "--attr-source",
    "--config-env",
    "--git-dir",
    "--namespace",
    "--shallow-file",
    "--super-prefix",
    "--work-tree",
];

/// `git grep`'s short options that take a value, as [`RG_SHORT`].
const GIT_GREP_SHORT: &str = "ABCefm";

/// `git grep`'s long options that take a value, as [`RG_LONG`].
const GIT_GREP_LONG: &[&str] = &[
    "after-context",
    "before-context",
    "context",
    "file",
    "max-count",
    "max-depth",
    "regexp",
    "threads",
];

/// The words among `git grep`'s options that combine patterns, and that git lists with them. Not
/// `--or`, which it drops.
const GIT_GREP_OPERATORS: &[&str] = &["(", ")", "--and", "--not"];

/// The short options of `git log` and `git diff` that take a value, as [`RG_SHORT`].
const GIT_LOG_SHORT: &str = "GILOSln";

/// The long options of `git log` and `git diff` that take a value apart from them, as
/// [`RG_LONG`].
const GIT_LOG_LONG: &[&str] = &[
    "after",
    "anchored",
    "author",
    "before",
    "color-moved-ws",
    "committer",
    "date",
    "decorate-refs",
    "decorate-refs-exclude",
    "diff-algorithm",
    "diff-filter",
    "diff-merges",
    "dst-prefix",
    "encoding",
    "exclude",
    "exclude-hidden",
    "find-object",
    "glob",
    "grep",
    "grep-reflog",
    "ignore-matching-lines",
    "inter-hunk-context",
    "line-prefix",
    "max-age",
    "max-count",
    "max-depth",
    "min-age",
    "output",
    "output-indicator-context",
    "output-indicator-new",
    "output-indicator-old",
    "rotate-to",
    "since",
    "since-as-filter",
    "skip",
    "skip-to",
    "src-prefix",
    "stat-count",
    "stat-graph-width",
    "stat-name-width",
    "stat-width",
    "until",
    "word-diff-regex",
    "ws-error-highlight",
];

/// The long options of `git log` whose value is a regex.
const GIT_LOG_REGEXES: &[&str] = &["author", "committer", "grep", "grep-reflog"];

/// The options of `git log` and `git diff` that take no value apart from them, though the name
/// of one of [`GIT_LOG_LONG`] starts with theirs.
const GIT_LOG_FLAGS: &[&str] = &["color", "color-moved", "decorate", "stat", "word-diff"];

/// The dashes PowerShell reads before a parameter's name.
const DASHES: [char; 4] = ['-', '\u{2013}', '\u{2014}', '\u{2015}'];

/// `Select-String`'s parameters that take no value.
const SELECT_STRING_SWITCHES: &[&str] = &[
    "allmatches",
    "casesensitive",
    "list",
    "noemphasis",
    "notmatch",
    "quiet",
    "raw",
    "simplematch",
];

/// `Select-String`'s parameters that take a value, but for `-Pattern`.
const SELECT_STRING_VALUES: &[&str] = &[
    "context",
    "culture",
    "encoding",
    "exclude",
    "include",
    "inputobject",
    "literalpath",
    "path",
];

/// An argument of a shell command, as a shell splits it at unquoted whitespace, and on Windows,
/// where the shell is PowerShell, at unquoted commas.
struct Arg {
    /// Where it is in the command, its quotes too.
    span: Range<usize>,
    /// Its text without its quotes.
    text: String,
    /// The first character it is written with.
    lead: char,
    /// Whether an unquoted comma follows it, as between the items of a PowerShell array.
    listed: bool,
    /// Whether a shell may split it otherwise than this reads it: an escaped (`` `' ``, `\"`, and
    /// in a POSIX shell `\'`) or curly quote, one left open, a quote over several lines (a
    /// here-string, or one a comment opens), a `"` that PowerShell may pass on unescaped
    /// (`"a"" \x ""b"` too), a subexpression (`$(...)`, `${...}`) that runs or reads something of
    /// its own, or in a POSIX shell a backslash outside quotes, which it takes out with what it
    /// escapes (`--fi\le`, `x\ -e`). PowerShell's `'\\'` and `"\\"` are two backslashes: none
    /// escapes a quote.
    unsure: bool,
    /// Whether a shell may expand it into other words: it has a wildcard (`*`, `?`, `[`) or a
    /// variable (`$`) outside quotes.
    expands: bool,
    /// Whether a shell may make it other arguments, or an option, so that the arguments of a
    /// program take other roles than this reads: a variable (`$x`, in double quotes too, which
    /// PowerShell may pass on with its quotes), a PowerShell splat or array (`@x`), an empty one
    /// on Windows (`''`), which Windows PowerShell leaves out, one there with a blank in it and a
    /// backslash at its end (`'a b\'`), which escapes the quote Windows PowerShell puts after it,
    /// or in a POSIX shell a wildcard where it starts (`*`, `-*`), which may match a name such as
    /// `-f`.
    moves: bool,
}

/// A part of a command that runs as a command of its own: between `;`, `|`, `&`, parentheses,
/// braces, redirections and line ends that no quote holds.
struct Segment {
    /// What opened it, `None` at the command's start.
    opener: Option<char>,
    /// Where that is.
    at: usize,
    /// Whether it may be no command of its own, so that its first word names none: a
    /// redirection's target and what follows (`>rg x`), what follows a `)` or a `}`, a line or
    /// a word an escape or a comma goes on with (`` `; ``, `\` and a line end), and what a
    /// `{ ... }` handed to a command as a word holds (`cmd /c {rg x}`), which another shell may
    /// read.
    opaque: bool,
    /// Whether it is a redirection's target: opened by `<` or `>`, or by the `&` or `|` right
    /// after one (`2>&1`, `>|x`).
    redirect: bool,
    args: Vec<Arg>,
}

/// Where the shell command `text` holds a regex pattern rather than a path it reads: on Windows
/// the operand of a PowerShell operator in [`OPERATORS`], and the value of `Select-String
/// -Pattern` and the pattern of `rg`, `grep`, `findstr` and git's searches ([`git`], #4456). A
/// word of the command in one of them isn't read as a path. The files those commands search and
/// the pattern files they read (`-f`, `/G:`) are in none. Best effort, as the check it serves: a
/// part of the command that this may read otherwise than its shell ([`Arg::unsure`],
/// [`Segment::opaque`], PowerShell's `--%`, a here-document) has none, nor a search whose
/// arguments may take other roles than this reads ([`Arg::moves`], [`continues`]), one that may
/// be another program ([`invoked`]), nor a command that may make a search something else
/// ([`redefines`]).
pub(super) fn spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let Some((segments, git_is_git)) = commands(text) else {
        return spans;
    };
    for (i, segment) in segments.iter().enumerate() {
        let args = &segment.args;
        if segment.opaque
            || args.is_empty()
            || args.iter().any(|arg| arg.unsure || arg.text == "--%")
        {
            continue;
        }
        // A program's arguments may take other roles by what a shell passes it; a cmdlet's
        // only by a splat.
        let moved = args.iter().skip(1).any(|arg| arg.moves) || continues(&segments, i);
        let splat = args.iter().skip(1).any(|arg| arg.lead == '@');
        let found = match invoked(segment, text).as_deref() {
            Some("rg" | "grep" | "findstr" | "git") if moved => Vec::new(),
            Some("rg") => searched(args, RG_SHORT, RG_LONG, &[]),
            Some("grep") => searched(args, GREP_SHORT, GREP_LONG, &[]),
            Some("git") if !git_is_git => Vec::new(),
            Some("git") => git(args),
            Some("findstr") => findstr(args),
            Some("select-string" | "sls") if splat => Vec::new(),
            Some("select-string" | "sls") => select_string(args),
            _ => operands(segment),
        };
        let found = found.into_iter().filter_map(|i| args.get(i));
        spans.extend(found.filter(|arg| !arg.expands).map(|arg| arg.span.clone()));
    }
    spans
}

/// Where the shell command `text` has the arguments that a search surely or likely takes for its
/// regex, past those of [`spans`]: `Select-String`'s first argument with no name, the values of
/// `git log`'s [`GIT_LOG_REGEXES`], and the pattern of `rg`, `grep`, `findstr`, `git log` and
/// `git diff` where an argument the shell expands may give it another role (`rg '\(' $dir`).
/// Never the files a search reads, nor, where its role isn't sure, one with a `..`, which as a
/// path could lead anywhere on the drive (`'\(x\..\Windows'`). None in a part or a command that
/// may run something else, as in [`spans`]. Only a regex's escapes may be skipped in these, not
/// their other words.
pub(super) fn likely_regexes(text: &str) -> Vec<Range<usize>> {
    let mut regexes = Vec::new();
    let Some((segments, git_is_git)) = commands(text) else {
        return regexes;
    };
    for (i, segment) in segments.iter().enumerate() {
        let args = &segment.args;
        if segment.opaque || args.iter().any(|arg| arg.unsure || arg.text == "--%") {
            continue;
        }
        let found = match invoked(segment, text).as_deref() {
            Some("rg") => searched(args, RG_SHORT, RG_LONG, &[]),
            Some("grep") => searched(args, GREP_SHORT, GREP_LONG, &[]),
            Some("findstr") => findstr(args),
            Some("select-string" | "sls") => unnamed_pattern(args),
            Some("git") if git_is_git => git_log_regexes(args),
            _ => Vec::new(),
        };
        // A comma at the end goes on with the list, and the command, on the next line.
        let sure = !args.iter().skip(1).any(|arg| arg.moves)
            && !continues(&segments, i)
            && !args.last().is_some_and(|arg| arg.listed);
        let found = found.into_iter().filter_map(|i| args.get(i));
        regexes.extend(
            found
                .filter(|arg| !arg.expands && (sure || !arg.text.contains("..")))
                .map(|arg| arg.span.clone()),
        );
    }
    regexes
}

/// Whether the shell command `text` may have a here-document: a `<<` that isn't surely in quotes
/// (`grep '^<<<<<<<' x`).
fn reads_lines(text: &str) -> bool {
    if !text.contains("<<") {
        return false;
    }
    // A POSIX shell's escaped quotes may open and close other strings than these.
    let escapes_quotes = !cfg!(windows) && (text.contains("\\'") || text.contains("\\\""));
    let strings = match escapes_quotes {
        true => Vec::new(),
        false => super::quoted_strings(text),
    };
    let mut outside = 0;
    for string in strings {
        if text[outside..string.start].contains("<<") {
            return true;
        }
        outside = string.end;
    }
    text[outside..].contains("<<")
}

/// The parts of the shell command `text`, and whether `git` surely runs git in them. `None` if
/// one of [`SEARCHES`] may run something else ([`redefines`]), or the command has a
/// here-document, whose lines are what a command reads, not commands of their own.
fn commands(text: &str) -> Option<(Vec<Segment>, bool)> {
    if reads_lines(text) {
        return None;
    }
    let segments = segments(text);
    let runs_git =
        |segment: &Segment| !segment.opaque && invoked(segment, text).as_deref() == Some("git");
    let git_is_git = !redefines(&segments, names_git, runs_git);
    // `git grep` names a search, but makes it nothing else.
    let harmless = |segment: &Segment| git_is_git && runs_git(segment);
    let redefined = redefines(&segments, names_search, harmless);
    (!redefined).then_some((segments, git_is_git))
}

/// Whether the `..` at `span` in the shell command `text` is PowerShell's range operator between
/// two groups, where only an expression can stand: in the index of a variable or a group
/// (`$l[($a-1)..($b-1)]`, `(gc $f)[($a)..($b)]`), or first in a group or a block
/// (`{ ($n-12)..($n+45) | ... }`). Anywhere else it may be an argument of its own, so the folder
/// above: also after a `;` or a line end, which a comma or a backtick before it goes on with, and
/// in a bare word (`dir [($x)..($x)]`). An index counts only outside a string, of which PowerShell
/// expands the variable but not its index: where every `"` before it opens or closes one of the
/// `strings` surely closed, or is in one.
pub(super) fn range_operator(
    text: &str,
    span: &std::ops::Range<usize>,
    strings: &[std::ops::Range<usize>],
) -> bool {
    let before = &text[..span.start];
    if &text[span.clone()] != ".." || !text[span.end..].starts_with('(') || before.contains('`') {
        return false;
    }
    let mut depth = 0;
    let mut group = None;
    for (at, c) in before.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => depth -= 1,
            _ if depth == 0 => return false,
            // Only names, numbers, indexes and arithmetic: a quote may hold a parenthesis of its
            // own.
            _ if c.is_ascii_alphanumeric() || "$_.+-*/[] ".contains(c) => {}
            _ => return false,
        }
        if depth == 0 {
            group = Some(at);
            break;
        }
    }
    let Some(before) = group.map(|at| before[..at].trim_end_matches([' ', '\t'])) else {
        return false;
    };
    let Some(indexed) = before.strip_suffix('[') else {
        return before.ends_with(['(', '{']);
    };
    let within = |s: &std::ops::Range<usize>| s.start <= span.start && span.end <= s.end;
    let in_string = strings.iter().any(within)
        || before.char_indices().any(|(at, c)| {
            CURLY_QUOTES.contains(&c)
                || c == '"' && !strings.iter().any(|s| s.start <= at + 1 && at <= s.end)
        });
    if in_string {
        return false;
    }
    // The whole word before the index: a variable and its members, or a group.
    let word = indexed
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || "$_.".contains(c)))
        .map_or(indexed, |at| {
            &indexed[at + indexed[at..].chars().next().map_or(1, char::len_utf8)..]
        });
    let around = indexed[..indexed.len() - word.len()].chars().next_back();
    let variable = word.strip_prefix('$').is_some_and(|name| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && !name.contains('$')
            && !name.contains("..")
    }) && around.is_none_or(|c| c.is_whitespace() || "({;|".contains(c));
    // A group in a bare word (`a$(1)[...]`) is no value of its own.
    variable || (indexed.ends_with(')') && !before.contains("$("))
}

/// Where the PowerShell command `text` has a quoted `..` that is a statement of its own and that it
/// surely only shows: at its top or in a `ForEach-Object` block there, whose output nothing takes
/// (`1 | % { $_; '..' }`). Not where a pipe, an assignment, a redirection or a value in parentheses
/// may hand it on (`1 | % { '..' } | ls`, `$x = 1 | % { '..' }`), nor in any other block, nor where
/// the command may make `ForEach-Object` something else. `strings`: its quoted ones.
pub(super) fn shown(text: &str, strings: &[Range<usize>]) -> Vec<Range<usize>> {
    /// What is open: the command itself, a block, parentheses or an index.
    struct Open {
        opener: Option<char>,
        /// How many were found before it.
        first: usize,
        /// Whether the command only shows what it puts out.
        shows: bool,
        /// Whether its statement so far assigns something.
        assigns: bool,
    }
    const EACH: &[&str] = &["%", "foreach-object"];
    let dots = strings.iter().filter(|it| &text[(*it).clone()] == "..");
    let mut dots = dots.peekable();
    if dots.peek().is_none() {
        return Vec::new();
    }
    // The command without what its quotes hold.
    let mut bare = String::with_capacity(text.len());
    for string in strings {
        bare.push_str(&text[bare.len()..string.start - 1]);
        bare.extend(std::iter::repeat_n('_', string.len() + 2));
    }
    bare.push_str(&text[bare.len()..]);
    let names = |word: &str| {
        word.split(['\\', '/', ':'])
            .any(|name| EACH.contains(&name) || name == "out-default")
    };
    if bare.contains(['\'', '"', '`', '#'])
        || text.to_lowercase().contains("psdefaultparametervalues")
        || redefines(&segments(text), names, |_| false)
    {
        return Vec::new();
    }
    let goes_nowhere = |end: usize| {
        let next = bare[end..].trim_start().chars().next();
        matches!(next, None | Some(';' | '}'))
    };
    let in_each = |end: usize| {
        let before = bare[..end].trim_end();
        EACH.iter().any(|name| {
            let (start, named) = before
                .len()
                .checked_sub(name.len())
                .and_then(|at| before.split_at_checked(at))
                .unwrap_or_default();
            named.eq_ignore_ascii_case(name) && start.trim_end().ends_with('|')
        })
    };
    let mut found = Vec::new();
    let mut open = vec![Open {
        opener: None,
        first: 0,
        shows: true,
        assigns: false,
    }];
    for (at, c) in bare.char_indices() {
        let Some(inner) = open.last_mut() else {
            return Vec::new();
        };
        if let Some(string) = dots.next_if(|it| it.start - 1 == at) {
            let before = bare[..at].trim_end();
            let starts = before.is_empty() || before.ends_with([';', '{']);
            if starts && goes_nowhere(string.end + 1) {
                found.push(string.clone());
            }
            continue;
        }
        match c {
            ';' => inner.assigns = false,
            '=' => inner.assigns = true,
            '(' | '{' | '[' => {
                let shows = c == '{' && !inner.assigns && in_each(at);
                open.push(Open {
                    opener: Some(c),
                    first: found.len(),
                    shows,
                    assigns: false,
                });
            }
            ')' | '}' | ']' => {
                let pair = match c {
                    ')' => '(',
                    '}' => '{',
                    _ => '[',
                };
                if inner.opener != Some(pair) {
                    return Vec::new();
                }
                if !(inner.shows && goes_nowhere(at + 1)) {
                    found.truncate(inner.first);
                }
                open.pop();
            }
            _ => {}
        }
    }
    if let Some(unclosed) = open.get(1) {
        found.truncate(unclosed.first);
    }
    found
}

/// A command at the top of a shell command that surely runs, and in the shell itself.
pub(super) struct Plain {
    /// Its name and arguments, without their quotes.
    pub(super) words: Vec<String>,
    /// Where it ends in the text.
    pub(super) end: usize,
    /// Whether nothing before it may rename, remove or replace a folder ([`keeps_folders`]).
    pub(super) kept: bool,
    /// Whether a command after it may run although it didn't: it follows an `&&`, and its list
    /// isn't the last (`x && cd y; z`).
    pub(super) skippable: bool,
}

/// What joins a part of a shell command to what comes before it.
#[derive(Clone, Copy, PartialEq)]
enum Joint {
    /// Nothing: it starts a list of commands, as the first or after a `;` or a line end.
    Start,
    /// A single `&`, which ends a list, or PowerShell's call operator.
    Apart,
    And,
    Or,
    Pipe,
    /// It is a redirection's target.
    Redirect,
    /// A parenthesis or a brace.
    Group,
}

/// What joins `segments[i]` to what comes before it. A line end after an `&&`, `||` or `|` goes on
/// with it.
fn joint(segments: &[Segment], mut i: usize) -> Joint {
    let empty = |it: &Segment| it.args.is_empty() && !it.redirect;
    let line_end = |it: &Segment| matches!(it.opener, Some('\n' | '\r'));
    if line_end(&segments[i]) {
        while i > 0 && line_end(&segments[i]) && empty(&segments[i - 1]) {
            i -= 1;
        }
        if !matches!(segments[i].opener, Some('&' | '|')) {
            return Joint::Start;
        }
    }
    let segment = &segments[i];
    let after = |c: char| {
        let before = i.checked_sub(1).map(|i| &segments[i]);
        before.is_some_and(|it| empty(it) && it.opener == Some(c) && it.at + 1 == segment.at)
    };
    match segment.opener {
        _ if segment.redirect => Joint::Redirect,
        None | Some(';') => Joint::Start,
        Some('&') if after('&') => Joint::And,
        Some('&') if after('|') => Joint::Pipe,
        Some('&') => Joint::Apart,
        Some('|') if after('|') => Joint::Or,
        Some('|') => Joint::Pipe,
        Some(_) => Joint::Group,
    }
}

/// Whether a command ends with `segments[i]` and hands nothing on: nothing comes after it, or a
/// `;`, a line end, `&&` or `||`.
fn ends(segments: &[Segment], i: usize) -> bool {
    let Some(next) = segments.get(i + 1) else {
        return true;
    };
    let doubled = || {
        next.args.is_empty()
            && segments
                .get(i + 2)
                .is_some_and(|after| after.opener == next.opener && after.at == next.at + 1)
    };
    match next.opener {
        None | Some(';' | '\n' | '\r') => true,
        Some('&' | '|') => doubled(),
        _ => false,
    }
}

/// Whether the `&` that opens `segments[i]` puts the list before it in a shell of its own: not one
/// of an `&&`, a `|&` or a redirection (`&>x`), nor PowerShell's call operator, which has nothing
/// or a `=` before it. In a POSIX shell, what comes before it may end in `=` (`x= &`).
fn in_background(segments: &[Segment], i: usize) -> bool {
    let [.., before, segment] = &segments[..=i] else {
        return false;
    };
    let goes_on = segment.args.is_empty()
        && segments.get(i + 1).is_some_and(|next| {
            matches!(next.opener, Some('&' | '>')) && next.at == segment.at + 1
        });
    segment.opener == Some('&')
        && !goes_on
        && joint(segments, i) == Joint::Apart
        && match before.args.last() {
            Some(last) => !(cfg!(windows) && last.text.ends_with('=')),
            None => matches!(before.opener, Some(')' | '}')),
        }
}

/// Where the shell command `text` has the first thing that [`segments`] may read otherwise than the
/// shell: a comment, a here-document, PowerShell's `--%` or a curly quote. Its end if it has none.
fn read_up_to(text: &str) -> usize {
    let unread = ["#", "<<", "--%"].iter().filter_map(|it| text.find(it));
    unread
        .chain(text.find(CURLY_QUOTES))
        .min()
        .unwrap_or(text.len())
}

/// Where what a shell reads as one piece, opened at `at` in `text`, ends: past the quote or the
/// parenthesis or brace that closes it, also where it holds others (`"$(x "y")"`).
pub(super) fn past(text: &str, at: usize, ps: bool) -> usize {
    /// Stands for the quote of a POSIX shell's `$'...'`, in which it reads escapes: no byte that a
    /// text has.
    const ESCAPED: u8 = 0xFF;
    let bytes = text.as_bytes();
    let escape = if ps { b'`' } else { b'\\' };
    let mut open: Vec<u8> = Vec::new();
    let mut i = at;
    while let Some(&c) = bytes.get(i) {
        let dollar = i > 0 && bytes[i - 1] == b'$';
        match open.last() {
            Some(&inside) if c == inside || (inside == ESCAPED && c == b'\'') => {
                open.pop();
                if open.is_empty() {
                    return i + 1;
                }
            }
            Some(b'\'') => {}
            _ if c == escape => i += 1,
            Some(b'"') => match c {
                b'(' if dollar => open.push(b')'),
                b'`' => open.push(c),
                _ => {}
            },
            Some(&ESCAPED) => {}
            _ => match c {
                b'\'' if !ps && dollar => open.push(ESCAPED),
                b'\'' | b'"' | b'`' => open.push(c),
                b'(' => open.push(b')'),
                b'{' => open.push(b'}'),
                _ => {}
            },
        }
        i += 1;
    }
    text.len()
}

/// Notes in `compounds`, for each compound command of a POSIX shell still open, how many
/// parentheses and braces were open where it started: those that `segment`, `depth` deep, starts
/// are added, and the one it ends is taken out.
fn compound(segment: &Segment, text: &str, depth: i32, compounds: &mut Vec<i32>) {
    if segment.redirect {
        return;
    }
    for (n, arg) in segment.args.iter().enumerate() {
        let word = &text[arg.span.clone()];
        match word {
            "if" | "while" | "until" | "for" | "select" | "case" => compounds.push(depth),
            "fi" | "done" | "esac"
                if n == 0 && !segment.opaque && compounds.last() == Some(&depth) =>
            {
                compounds.pop();
            }
            _ => {}
        }
        if !BEFORE_COMMANDS.contains(&word) {
            return;
        }
    }
}

/// Where the list of commands that `rest` is in ends, outside any quotes and groups, and whether by
/// a single `&`. `None` where this can't tell.
fn list_end(rest: &str) -> Option<(usize, bool)> {
    let ps = cfg!(windows);
    let bytes = rest.as_bytes();
    let blank = |c: u8| b" \t\r\n".contains(&c);
    // The last character before `i` that is no blank, comments left out.
    let mut last = 0;
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        let before = i.checked_sub(1).map_or(b' ', |at| bytes[at]);
        let next = bytes.get(i + 1).copied();
        match c {
            _ if c == if ps { b'`' } else { b'\\' } => {
                i += if ps && bytes[i + 1..].starts_with(b"\r\n") {
                    2
                } else {
                    1
                };
            }
            b'\'' | b'"' | b'`' | b'(' | b'{' => {
                let end = past(rest, i, ps);
                let piece = bytes.get(i..end)?;
                // A comment or a here-document in a command of its own may hold a quote that opens
                // nothing.
                let unread = piece.windows(2).any(|two| two == b"<<")
                    || (piece.contains(&b'#') && piece.iter().any(|c| b"({`".contains(c)));
                if end == rest.len() || unread {
                    return None;
                }
                i = end - 1;
            }
            b')' | b'}' => return None,
            b'#' if blank(before) || b";&|".contains(&before) => {
                i = rest[i..].find('\n').map_or(rest.len(), |at| i + at);
                continue;
            }
            b'&' if next == Some(b'&') => i += 1,
            b'&' => {
                // One of a redirection or a `|&`, or PowerShell's call operator.
                let joins = next == Some(b'>')
                    || b"<>|".contains(&before)
                    || (ps && (last == 0 || b"&|=".contains(&last)));
                if !joins {
                    return Some((i, true));
                }
            }
            b';' => return Some((i, false)),
            b'\n' if last != b'&' && last != b'|' => return Some((i, false)),
            _ => {}
        }
        if !blank(c) {
            last = c;
        }
        i += 1;
    }
    Some((rest.len(), false))
}

/// Whether a single `&` may end the list of commands that `rest` is in, which starts at something
/// that [`segments`] may read otherwise than the shell. `top`: whether that is in no group and no
/// compound command.
fn may_run_apart(rest: &str, top: bool) -> bool {
    static COMPOUND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:if|while|until|for|select|case)\b").expect("valid regex")
    });
    static APART: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|[^&<>|])&(?:[^&>]|$)").expect("valid regex"));
    let unread = cfg!(windows)
        && (["@'", "@\"", "<#", "--%"]
            .iter()
            .any(|it| rest.contains(it))
            || rest.contains(CURLY_QUOTES));
    let end = if top && !unread { list_end(rest) } else { None };
    match end {
        Some((at, apart)) if !COMPOUND.is_match(&rest[..at]) => apart,
        _ => APART.is_match(rest),
    }
}

/// The commands of the shell command `text` that surely run, one after the other, or with all
/// that comes before them in a list of `&&` (`x && cd y`, [`Plain::skippable`]): those in no
/// group or block, that no `||` before them may skip and nothing after them puts in a shell of
/// their own (`cd x | y`, `cd x &`, `cd x && y &`, `cd x && (y) &`). Up to the first thing that
/// this may read otherwise than the shell ([`read_up_to`], [`Arg::unsure`]).
pub(super) fn plain_commands(text: &str) -> Vec<Plain> {
    let limit = read_up_to(text);
    let segments = segments(text);
    let mut found: Vec<Plain> = Vec::new();
    let mut depth = 0;
    let mut kept = true;
    // The first of `found` in this list, all of which a `&` at its end puts in a shell of its own.
    let mut list = 0;
    // Whether only `&&` and pipes joined the commands so far of this part of the list, which a `||`
    // or a group ends too, and the first of `found` in it.
    let mut joined = true;
    let mut part = 0;
    // The compound commands still open: a `;` in one ends no list around it.
    let mut compounds = Vec::new();
    // Which of `found` follow an `&&`.
    let mut chained = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        match segment.opener {
            Some('(' | '{') => depth += 1,
            Some(')' | '}') => depth -= 1,
            _ => {}
        }
        let outside = compounds.is_empty();
        if in_background(&segments, i) {
            let from = if depth <= 0 && outside { list } else { part };
            // A `&` in a group may have taken some of this list already.
            found.truncate(from);
            chained.truncate(from);
            part = part.min(found.len());
            list = list.min(found.len());
        } else if depth == 0 && outside && joint(&segments, i) == Joint::Start {
            list = found.len();
        }
        let Some(last) = segment.args.last() else {
            // A `;` or a line end before a comment or the command's end.
            joined &= !matches!(segment.opener, Some('(' | ')' | '{' | '}'));
            continue;
        };
        let joint = joint(&segments, i);
        let goes_on = matches!(joint, Joint::And | Joint::Pipe | Joint::Redirect);
        if !goes_on {
            found[part..].iter_mut().for_each(|it| it.skippable = true);
            part = found.len();
        }
        joined = joint == Joint::Start || (joined && goes_on);
        if !cfg!(windows) {
            compound(segment, text, depth, &mut compounds);
        }
        if last.span.end > limit || segment.args.iter().any(|arg| arg.unsure) {
            found[part..].iter_mut().for_each(|it| it.skippable = true);
            let top = depth == 0 && compounds.is_empty();
            if may_run_apart(&text[segment.args[0].span.start..], top) {
                found.truncate(list);
                chained.truncate(list);
            }
            break;
        }
        let after_and = joined && joint == Joint::And;
        let surely = joint == Joint::Start || after_and;
        if depth == 0 && surely && ends(&segments, i) && !segment.opaque {
            found.push(Plain {
                words: segment.args.iter().map(|arg| arg.text.clone()).collect(),
                end: last.span.end,
                kept,
                skippable: false,
            });
            chained.push(after_and);
        }
        kept &= keeps_folders(segment, text);
    }
    // What starts a list surely runs.
    for (command, chained) in found.iter_mut().zip(chained) {
        command.skippable &= chained;
    }
    found
}

/// What may make a command another one.
pub(super) static DEFINES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:alias|function|eval|source|enable)\b|\(\s*\)|(?:^|[;\n&|({])\s*\.\s")
        .expect("valid regex")
});

/// The last argument of the command before it, in a POSIX shell: `$_`, `${_}`.
pub(super) static LAST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{?_(?:\W|$)").expect("valid regex"));

/// Where the POSIX shell command `text` has the arguments of a `mkdir` at its top, which makes
/// folders and reads nothing. None where `mkdir` may be a command of its own, or another may take its
/// last argument (`$_`).
pub(super) fn made_folders(text: &str) -> Vec<Range<usize>> {
    let limit = read_up_to(text);
    if DEFINES.is_match(&text[..limit]) || LAST.is_match(text) {
        return Vec::new();
    }
    let segments = segments(text);
    let mut found = Vec::new();
    let mut depth = 0;
    for (i, segment) in segments.iter().enumerate() {
        match segment.opener {
            Some('(' | '{') => depth += 1,
            Some(')' | '}') => depth -= 1,
            _ => {}
        }
        let Some(last) = segment.args.last() else {
            continue;
        };
        if last.span.end > limit || segment.args.iter().any(|arg| arg.unsure) {
            break;
        }
        let starts = matches!(joint(&segments, i), Joint::Start | Joint::And | Joint::Or);
        let makes = invoked(segment, text).is_some_and(|name| name == "mkdir");
        if depth == 0 && starts && !segment.opaque && makes {
            found.extend(segment.args[1..].iter().map(|arg| arg.span.clone()));
        }
    }
    found
}

/// Where the POSIX shell command `text` has the arguments that a command at its top only prints, and
/// that no other command is handed: `echo '///'`, but not `echo '///' | xargs ls`,
/// `x=$(echo '///')`, `printf -v x '///'` or `echo '///'; ls $_`. Nor in an `if`, a loop or a `case`,
/// whose output may go on as a whole, nor what it writes in a file that a command after it may read,
/// or where `echo` may be a command of its own or `exec` may send what it prints to a file.
pub(super) fn printed(text: &str) -> Vec<Range<usize>> {
    static EXEC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bexec\b[^;]*[<>]").expect("valid regex"));
    let limit = read_up_to(text);
    let read = &text[..limit];
    if DEFINES.is_match(read) || LAST.is_match(text) || EXEC.is_match(read) {
        return Vec::new();
    }
    let segments = segments(text);
    let mut found = Vec::new();
    let mut compounds = Vec::new();
    let mut depth = 0;
    for (i, segment) in segments.iter().enumerate() {
        match segment.opener {
            Some('(' | '{') => depth += 1,
            Some(')' | '}') => depth -= 1,
            _ => {}
        }
        let Some(last) = segment.args.last() else {
            continue;
        };
        if last.span.end > limit || segment.args.iter().any(|arg| arg.unsure) {
            break;
        }
        compound(segment, text, depth, &mut compounds);
        let Some(name) = invoked(segment, text).filter(|it| super::shell_writes::prints(it)) else {
            continue;
        };
        // Where its output goes is past its redirections: `echo x 2>/dev/null | y`.
        let redirects = segments[i + 1..].iter().take_while(|next| next.redirect);
        let end = i + redirects.count();
        // `2>&1` goes to another stream, `> 1` to a file.
        let file = |to: &Segment| {
            let stream = to.opener == Some('&');
            to.args.first().is_some_and(|to| match to.text.as_str() {
                "1" | "2" | "-" => !stream,
                "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty" => false,
                _ => true,
            })
        };
        let read_later = segments[i + 1..=end].iter().any(file)
            && segments[end + 1..].iter().any(|it| !it.args.is_empty());
        let args = &segment.args[1..];
        let sets = name == "printf" && args.first().is_some_and(|arg| arg.text.starts_with('-'));
        let starts = matches!(joint(&segments, i), Joint::Start | Joint::And | Joint::Or);
        let hands_on = sets || read_later || !ends(&segments, end);
        let top = depth == 0 && compounds.is_empty();
        if top && starts && !segment.opaque && !hands_on {
            found.extend(args.iter().map(|arg| arg.span.clone()));
        }
    }
    found
}

/// The commands that move or remove a folder.
const DISPLACERS: &[&str] = &[
    "mv",
    "move",
    "mi",
    "move-item",
    "ren",
    "rni",
    "rename-item",
    "rm",
    "rmdir",
    "rd",
    "ri",
    "del",
    "erase",
    "remove-item",
];

/// Where the shell command `text` has a part that may move or remove the folder it is in, or one
/// above that: a part that names one of [`DISPLACERS`], also after another command (`git mv`,
/// `sudo rm`, `xargs mv`), or a .NET method that moves one, unless every other word of it surely
/// leads into that folder (`rm -rf dist`). `runs_text`: whether a shell may run quoted text.
pub(super) fn displacing(text: &str, runs_text: bool) -> Vec<usize> {
    let displaces = |arg: &Arg| {
        let lower = plain(arg);
        let mut words = lower.split(|c: char| c.is_whitespace() || ";|&(){}'\"".contains(c));
        lower.ends_with("::move")
            || lower.ends_with(".moveto")
            || DISPLACERS.contains(&program(&lower))
            || (runs_text && words.any(|word| DISPLACERS.contains(&program(word))))
    };
    let leads_below = |arg: &Arg| {
        !arg.unsure
            && !arg.text.contains(['$', '%', '~', ':', '@'])
            && !arg.text.contains("..")
            && !arg.text.starts_with(['/', '\\'])
            && !arg.text.chars().all(|c| ['.', '/', '\\'].contains(&c))
    };
    let segments = segments(text);
    let displaced = |(i, segment): (usize, &Segment)| {
        let (named, others): (Vec<_>, Vec<_>) = segment.args.iter().partition(|arg| displaces(arg));
        if named.is_empty() {
            return None;
        }
        let doubled = i > 0 && segments[i - 1].args.is_empty();
        let piped = segment.opener == Some('|') && !doubled;
        // A value in parentheses or a block may name any folder.
        let next = segments.get(i + 1).and_then(|next| next.opener);
        let stays = !piped
            && !matches!(next, Some('(' | '{'))
            && named
                .iter()
                .all(|arg| !arg.text.contains(char::is_whitespace))
            && others.into_iter().all(leads_below);
        (!stays).then_some(segment.at)
    };
    segments.iter().enumerate().filter_map(displaced).collect()
}

/// Whether `segment` of the shell command `text` surely leaves every folder that is there where it
/// is: a redirection's target, values or assignments of them, or a command that
/// [`super::shell_writes::keeps_folders`] knows, its output perhaps assigned.
fn keeps_folders(segment: &Segment, text: &str) -> bool {
    // PowerShell's variables and types' properties (`[Text.Encoding]::UTF8`), and assignments.
    static NAMED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:\$(?:env:)?\w+|\[[\w.]+\]::\w+)$").expect("valid regex"));
    static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
        let named = r"(?:\$(?:env:)?\w+|\[[\w.]+\]::\w+)";
        Regex::new(&if cfg!(windows) {
            format!(r#"^{named}=(?:['"]|\d+$|{named}$)"#)
        } else {
            r"^[A-Za-z_]\w*=".into()
        })
        .expect("valid regex")
    });
    if segment.redirect {
        return true;
    }
    // A POSIX shell looks for a `cd`'s folder in those of `CDPATH` first.
    let looks_elsewhere = |arg: &Arg| {
        let lower = arg.text.to_lowercase();
        lower.starts_with("cdpath=") || lower.starts_with("cdpath+=")
    };
    if segment.opaque || segment.args.iter().any(looks_elsewhere) {
        return false;
    }
    let raw = |arg: &Arg| &text[arg.span.clone()];
    let mut args = segment.args.as_slice();
    while let [target, equals, rest @ ..] = args
        && cfg!(windows)
        && equals.text == "="
        && NAMED.is_match(raw(target))
    {
        args = rest;
    }
    let value = |arg: &Arg| {
        let plain = cfg!(windows)
            && segment.opener != Some('&')
            && (matches!(arg.lead, '\'' | '"' | '0'..='9') || NAMED.is_match(raw(arg)));
        // A type's method may do anything: `[IO.Directory]::Move(...)`.
        (plain || ASSIGNED.is_match(raw(arg))) && !text[arg.span.end..].starts_with('(')
    };
    if args.iter().all(value) {
        return true;
    }
    let bare = !raw(&args[0]).contains(['\'', '"', '\\', '/']);
    let rest: Vec<&str> = args[1..].iter().map(|arg| arg.text.as_str()).collect();
    bare && super::shell_writes::keeps_folders(&command(&args[0]), &rest)
}

/// The arguments of the shell command `text` that are written with quotes, without them, and
/// where each is.
pub(super) fn quoted_arguments(text: &str) -> Vec<(Range<usize>, String)> {
    segments(text)
        .into_iter()
        .flat_map(|segment| segment.args)
        .filter(|arg| text[arg.span.clone()].contains(['\'', '"']))
        .map(|arg| (arg.span, arg.text))
        .collect()
}

/// The quoted arguments of the shell command `text` with a blank in them that read as one path, or
/// the value of an option that does, and where each is. Not those of a command that only prints
/// them, nor code or a sentence.
pub(super) fn quoted_paths(text: &str) -> Vec<(Range<usize>, String)> {
    static UNLIKE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"[;{}|<>'"\n\r]|\s\.\.[/\\]|\.\.\s"#).expect("valid regex"));
    let prints = |segment: &Segment| {
        let name = segment.args.first().map(command);
        !segment.redirect && name.is_some_and(|name| super::shell_writes::prints(&name))
    };
    segments(text)
        .into_iter()
        .filter(|segment| !prints(segment))
        .flat_map(|segment| segment.args)
        .filter(|arg| text[arg.span.clone()].contains(['\'', '"']))
        .map(|arg| {
            let value = match arg.text.split_once('=') {
                Some((option, value)) if option.starts_with('-') => value.to_owned(),
                _ => arg.text,
            };
            (arg.span, value)
        })
        .filter(|(_, path)| path.contains(char::is_whitespace) && !UNLIKE.is_match(path))
        .collect()
}

/// Where the shell command `text` goes to the home folder by a `cd` that names no folder: `cd`,
/// `cd --`, `command cd -P`. In PowerShell the other names of `Set-Location` do the same. Not after
/// a pipe, which hands it one or puts it in a shell of its own.
pub(super) fn bare_changes(text: &str) -> Vec<usize> {
    const NAMES: &[&str] = &["cd", "chdir", "sl", "set-location"];
    let segments = segments(text);
    let bare = |(i, segment): (usize, &Segment)| {
        let doubled = i > 0 && {
            let before = &segments[i - 1];
            before.args.is_empty() && before.opener == Some('|')
        };
        let piped = segment.opener == Some('|') && !doubled;
        if segment.redirect || piped || matches!(segment.opener, Some(')' | '}')) {
            return None;
        }
        let at = segment
            .args
            .iter()
            .position(|arg| cfg!(windows) || !BEFORE_COMMANDS.contains(&arg.text.as_str()))?;
        let name = &segment.args[at];
        let changes = match cfg!(windows) {
            true => NAMES.contains(&command(name).as_str()),
            false => name.text.replace('\\', "") == "cd",
        };
        // The stream of a redirection: `cd 2>/dev/null`.
        let next = segments.get(i + 1).filter(|next| next.redirect);
        let stream = |arg: &Arg| {
            let digit = arg.text.len() == 1 && arg.text.starts_with(|c: char| c.is_ascii_digit());
            digit && next.is_some_and(|next| next.at == arg.span.end)
        };
        let no_folder = segment.args[at + 1..]
            .iter()
            .all(|arg| (arg.text.len() > 1 && arg.text.starts_with('-')) || stream(arg));
        (changes && no_folder && !continues(&segments, i)).then_some(name.span.start)
    };
    segments.iter().enumerate().filter_map(bare).collect()
}

/// The parts of the shell command `text` ([`Segment`]) and their arguments, with `'` and `"`
/// quoting as PowerShell and POSIX shells read them.
fn segments(text: &str) -> Vec<Segment> {
    let mut segments = vec![Segment {
        opener: None,
        at: 0,
        opaque: false,
        redirect: false,
        args: Vec::new(),
    }];
    // For each `{` still open, whether the parts in it are opaque.
    let mut braces = Vec::new();
    let mut arg: Option<Arg> = None;
    let mut quote = None;
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        let variable = c == '$'
            && text[end..].starts_with(|n: char| n.is_alphanumeric() || "_{(@*#?!$".contains(n));
        if let Some(open) = quote {
            let current = arg.as_mut().expect("a quote is in an argument");
            current.span.end = end;
            current.moves |= open == '"' && variable;
            if c == open {
                quote = None;
            } else {
                current.text.push(c);
            }
            continue;
        }
        let boundary = BOUNDARIES.contains(c);
        // A POSIX shell keeps a comma in its word (`-e,`).
        let comma = cfg!(windows) && c == ',';
        if !(boundary || comma || c.is_whitespace()) {
            let current = arg.get_or_insert_with(|| Arg {
                span: at..end,
                text: String::new(),
                lead: c,
                listed: false,
                unsure: false,
                expands: false,
                moves: false,
            });
            current.span.end = end;
            if matches!(c, '\'' | '"') {
                quote = Some(c);
            } else {
                let wildcard = "*?[".contains(c);
                let starts = !current.text.chars().any(|first| first != '-');
                current.expands |= wildcard || c == '$';
                current.moves |= variable
                    || (c == '@' && current.text.is_empty())
                    || (!cfg!(windows) && wildcard && starts);
                current.unsure |= !cfg!(windows) && c == '\\';
                current.text.push(c);
            }
            continue;
        }
        let segment = segments.last_mut().expect("there is a segment");
        segment.args.extend(arg.take());
        if comma && let Some(last) = segment.args.last_mut() {
            last.listed = true;
        }
        if boundary {
            let redirect = matches!(c, '<' | '>')
                || (matches!(c, '&' | '|') && text[..at].ends_with(['<', '>']));
            let opaque = opens_opaque(&text[..at], c, segment, &mut braces);
            segments.push(Segment {
                opener: Some(c),
                at,
                opaque,
                redirect,
                args: Vec::new(),
            });
        }
    }
    let segment = segments.last_mut().expect("there is a segment");
    if let Some(mut last) = arg.take() {
        last.unsure |= quote.is_some();
        segment.args.push(last);
    }
    for arg in segments.iter_mut().flat_map(|segment| &mut segment.args) {
        let raw = &text[arg.span.clone()];
        let escapes_end = arg.text.ends_with('\\') && arg.text.contains(char::is_whitespace);
        arg.moves |= cfg!(windows) && (arg.text.is_empty() || escapes_end);
        // One string of PowerShell's and nothing more: `"\\"`.
        let whole = || {
            let inner = raw.strip_prefix('"').and_then(|it| it.strip_suffix('"'));
            cfg!(windows) && inner.is_some_and(|it| !it.contains('"'))
        };
        arg.unsure |= raw.contains(['`', '\n', '\r'])
            || raw.contains(CURLY_QUOTES)
            || (raw.contains("\\\"") && !whole())
            || (!cfg!(windows) && raw.contains("\\'"))
            || ["$(", "${", "\"\""].iter().any(|s| raw.contains(s))
            || arg.text.contains('"');
    }
    segments
}

/// Whether the part of a command that the boundary `c` opens after `before`, the command's text
/// up to it, is [`Segment::opaque`]. `segment` is the part it ends, and `braces` whether each
/// `{` still open holds opaque parts.
fn opens_opaque(before: &str, c: char, segment: &Segment, braces: &mut Vec<bool>) -> bool {
    let outer = braces.last().copied().unwrap_or(false);
    let escaped = before.ends_with(['\\', '`']);
    match c {
        '{' => {
            let opaque = outer || escaped || !runs_block(segment);
            braces.push(opaque);
            opaque
        }
        '}' => {
            braces.pop();
            true
        }
        ')' | '<' | '>' => true,
        '\n' | '\r' => outer || before.trim_end().ends_with(['\\', '`', ',']),
        // A redirection's `&` or `|` (`>&rg`, `>|rg`) opens its target, no command.
        '&' | '|' if before.ends_with(['<', '>']) => true,
        _ => outer || escaped,
    }
}

/// Whether the shell itself runs the `{ ... }` that follows `segment`, rather than hand it to a
/// command as a word: in a POSIX shell where a command starts (`{ rg x; }`), and on Windows
/// after PowerShell's `&` or a keyword or command that runs it ([`BLOCK_RUNNERS`], `% { ... }`).
/// Elsewhere PowerShell holds it as a value that it may pass on as text.
fn runs_block(segment: &Segment) -> bool {
    if segment.opaque {
        return false;
    }
    match segment.args.as_slice() {
        [] if cfg!(windows) => segment.opener == Some('&'),
        [] => matches!(
            segment.opener,
            None | Some(';' | '&' | '|' | '{' | '\n' | '\r')
        ),
        [only] => cfg!(windows) && BLOCK_RUNNERS.contains(&only.text.to_lowercase().as_str()),
        _ => false,
    }
}

/// Whether `word`, in lowercase, names one of [`SEARCHES`], perhaps in a path or an assignment
/// (`alias:\rg`, `grep=cat`).
fn names_search(word: &str) -> bool {
    word.split(['\\', '/', ':', '='])
        .any(|name| SEARCHES.contains(&name.strip_suffix(".exe").unwrap_or(name)))
}

/// Whether `word`, in lowercase, names `git`, as [`names_search`] does a search, but in a path
/// only as its last name: a repository is often in a folder named `git` (`D:\git\x`).
fn names_git(word: &str) -> bool {
    word.split('=').any(|part| {
        let last = part.rsplit(['\\', '/', ':']).find(|name| !name.is_empty());
        matches!(last, Some("git" | "git.exe"))
    })
}

/// Whether the command may make a program that `names` finds in a word, one of [`SEARCHES`] or
/// `git`, run something else: it names one after a command's name (`function rg`,
/// `Set-Alias rg gc`, `alias grep=cat`), unless `harmless` says that command defines none,
/// assigns one in PowerShell (`$function:rg = { ... }`, `${alias:rg} = 'gc'`), defines one as a
/// POSIX shell's function (`rg() { ...; }`), changes `PATH`, where the shell finds a program
/// (`$env:PATH = ".;$env:PATH"`, `PATH=.:$PATH`, `SetEnvironmentVariable('Path', ...)`), runs
/// code that may define one ([`LOADERS`]), hands one on as a value in parentheses
/// (`Set-Alias -Name ('git') gc`), or defines what this can't read ([`defines_unread`]).
fn redefines(
    segments: &[Segment],
    names: impl Fn(&str) -> bool,
    harmless: impl Fn(&Segment) -> bool,
) -> bool {
    let path = |lower: &str| {
        lower.split(',').any(|word| word == "path")
            || ["path=", "path+=", "env:path"]
                .iter()
                .any(|s| lower.contains(s))
    };
    segments.iter().enumerate().any(|(i, segment)| {
        let mut operands = segment.args.iter().skip(1);
        let named = !harmless(segment) && operands.any(|arg| names(&plain(arg)));
        let assigned = segment.args.first().is_some_and(|first| {
            let lower = plain(first);
            (lower.contains("function:") || lower.contains("alias:")) && names(&lower)
        });
        let defined = segment.args.len() == 1
            && names(&command(&segment.args[0]))
            && segments
                .get(i + 1)
                .is_some_and(|next| next.opener == Some('('));
        let value = segment.opener == Some('(')
            && segment
                .args
                .first()
                .is_some_and(|first| matches!(first.lead, '\'' | '"') && names(&plain(first)));
        let paths = segment.args.iter().any(|arg| path(&plain(arg)));
        let loads = segment
            .args
            .first()
            .is_some_and(|first| LOADERS.contains(&program(&plain(first))));
        named || assigned || defined || value || paths || loads || defines_unread(segments, i)
    })
}

/// Whether the command in `segments[i]`, perhaps assigned (`$null = Set-Alias ...`), defines an
/// alias or a function whose name this can't surely read: one of [`ALIASERS`], or a command given
/// a path in PowerShell's `alias:` or `function:` drive, with an argument that a shell may make
/// another (`Set-Alias $name gc`), that goes on in another part (`Set-Alias ('g' + 'it') gc`), or
/// that a pipe hands to one of [`ALIASERS`].
fn defines_unread(segments: &[Segment], i: usize) -> bool {
    let args = &segments[i].args;
    let assigned = args
        .iter()
        .rposition(|arg| ASSIGNMENTS.contains(&arg.text.as_str()));
    let Some((first, rest)) = args[assigned.map_or(0, |at| at + 1)..].split_first() else {
        return false;
    };
    let first = plain(first);
    let name = program(&first);
    let aliaser = ALIASERS.contains(&name);
    let drive = |arg: &Arg| {
        let word = plain(arg);
        word.contains("alias:") || word.contains("function:")
    };
    let searches = name == "git" || SEARCHES.contains(&name);
    (aliaser || (!searches && rest.iter().any(drive)))
        && (rest.iter().any(|arg| arg.moves || arg.unsure)
            || continues(segments, i)
            || (aliaser && segments[i].opener == Some('|')))
}

/// The text of `arg` in lowercase, and on Windows without its backticks, which PowerShell drops
/// (`` Set-Alias r`g gc ``).
fn plain(arg: &Arg) -> String {
    let lower = arg.text.to_lowercase();
    if cfg!(windows) {
        lower.replace('`', "")
    } else {
        lower
    }
}

/// Which of the arguments of `segment` are the right operands of PowerShell's [`OPERATORS`]: on
/// Windows, where the shell is PowerShell, and only in an expression from the segment's start,
/// a chain of values (`$x`, `'a'`, `1`) and operators, perhaps assigned (`$y = $x -replace
/// '\s+', ' '`). Not after `&`, which runs the command its first value names, nor past a bare
/// word, which starts a command whose arguments the operators' names may be
/// (`$y = cmd /c type -split x`). A POSIX shell runs `$x -split y` as a command.
fn operands(segment: &Segment) -> Vec<usize> {
    let mut found = Vec::new();
    if !cfg!(windows) || segment.opener == Some('&') {
        return found;
    }
    let args = &segment.args;
    let value = |arg: &Arg| matches!(arg.lead, '$' | '\'' | '"' | '@' | '[' | '0'..='9');
    let mut wanted = true;
    for (i, arg) in args.iter().enumerate() {
        if wanted {
            if !value(arg) {
                break;
            }
            if i > 0 && operator(&args[i - 1]) {
                found.push(i);
            }
            wanted = arg.listed;
        } else if operator(arg) || (i == 1 && ASSIGNMENTS.contains(&arg.text.as_str())) {
            wanted = true;
        } else {
            break;
        }
    }
    found
}

/// Whether `arg` is one of PowerShell's [`OPERATORS`], written without quotes.
fn operator(arg: &Arg) -> bool {
    arg.lead == '-' && OPERATORS.contains(&arg.text.to_lowercase().as_str())
}

/// The name of the command that `arg` runs, in lowercase and without its folder or `.exe`.
fn command(arg: &Arg) -> String {
    program(&arg.text.to_lowercase()).to_owned()
}

/// `word`, in lowercase, without its folder or `.exe`.
fn program(word: &str) -> &str {
    let name = word.rsplit(['\\', '/']).next().unwrap_or_default();
    name.strip_suffix(".exe").unwrap_or(name)
}

/// The name of the command that `segment` of the shell command `text` surely runs ([`command`]):
/// one named bare, as the shell finds it in `PATH` (`rg`, `rg.exe`), not a program in a folder
/// (`./rg`, `C:\tools\rg.exe`), which may be any program, and run rather than a string
/// (`gc @('rg', ...)`): with quotes only after `&` (`& 'rg'`).
fn invoked(segment: &Segment, text: &str) -> Option<String> {
    let first = segment.args.first()?;
    let quoted = text[first.span.clone()].contains(['\'', '"']);
    let bare = !first.text.contains(['\\', '/']);
    (bare && (!quoted || segment.opener == Some('&'))).then(|| command(first))
}

/// Whether the arguments of the command in `segments[i]` may go on past where that part ends:
/// into a value in parentheses or braces that the shell passes on as arguments (`rg x ('-f') p`,
/// `rg x {-f,p}`), or past a redirection's target (`rg x >out -f p`).
fn continues(segments: &[Segment], i: usize) -> bool {
    for next in &segments[i + 1..] {
        if matches!(next.opener, Some('(' | '{')) {
            return true;
        }
        if !next.redirect {
            return false;
        }
        if next.args.len() > 1 {
            return true;
        }
    }
    false
}

/// Which of `args`, an `rg` or `grep` command's, hold its pattern: the values of `-e` and
/// `--regexp`, or without them and `-f`/`--file`, its first argument that isn't an option.
/// `short` and `long` are its options that take a value, and `operators` the words among its
/// options that combine patterns: past one, even cut short (`--an`), git takes no argument for
/// the pattern. A value of `-e` after an argument that isn't an option is none, as a grep that
/// stops reading options there (`POSIXLY_CORRECT`) reads it as a file, and none is in a command
/// with a long option cut short (`--fil`), which GNU's grep takes for the option it starts, nor
/// in one that takes no pattern (`rg --files`, `rg --type-list`), whose arguments are all paths
/// it reads.
fn searched(args: &[Arg], short: &str, long: &[&str], operators: &[&str]) -> Vec<usize> {
    let (mut found, mut positional) = (Vec::new(), Vec::new());
    let (mut given, mut options) = (false, true);
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].text.as_str();
        if !options || arg == "-" || !arg.starts_with('-') {
            if options && operators.contains(&arg) {
                given |= positional.is_empty();
            } else {
                positional.push(i);
            }
        } else if matches!(arg, "--" | "--end-of-options") {
            options = false;
        } else if let Some(name) = arg.strip_prefix("--") {
            let (name, attached) = name
                .split_once('=')
                .map_or((name, false), |(name, _)| (name, true));
            let cut_short =
                !long.contains(&name) && long.iter().any(|option| option.starts_with(name));
            if cut_short || matches!(name, "files" | "type-list") {
                return Vec::new();
            }
            given |= matches!(name, "regexp" | "file")
                || operators.iter().any(|operator| operator.starts_with(arg));
            if !attached && long.contains(&name) {
                i += 1;
            }
            if name == "regexp" && positional.is_empty() {
                found.push(i);
            }
        } else if let Some((at, c)) = arg.char_indices().skip(1).find(|&(_, c)| short.contains(c)) {
            given |= matches!(c, 'e' | 'f');
            if at + c.len_utf8() == arg.len() {
                i += 1;
            }
            if c == 'e' && positional.is_empty() {
                found.push(i);
            }
        }
        i += 1;
    }
    if !given {
        found.extend(positional.first());
    }
    found
}

/// Which of `args`, a `git` command's, hold the pattern of a search of its subcommand, found past
/// git's own options: `git grep`'s as [`searched`] finds it, and the values of `git log`'s `-G`
/// and `-S` and of `git diff`'s `-G`. git runs no alias in place of these subcommands.
fn git(args: &[Arg]) -> Vec<usize> {
    let at = subcommand(args);
    let Some(subcommand) = args.get(at) else {
        return Vec::new();
    };
    let args = &args[at..];
    let found = match subcommand.text.as_str() {
        "grep" if !args.iter().any(opens_pager) => {
            searched(args, GIT_GREP_SHORT, GIT_GREP_LONG, GIT_GREP_OPERATORS)
        }
        "log" => pickaxe(args, "GS", &[]),
        "diff" => pickaxe(args, "G", &[]),
        _ => Vec::new(),
    };
    found.into_iter().map(|i| i + at).collect()
}

/// Which of `args`, a `git` command's, hold a regex of `git log` or `git diff`: as [`git`] finds
/// them, and the values of `git log`'s [`GIT_LOG_REGEXES`]. None where a shell may expand one of
/// git's own options, before the subcommand, into others.
fn git_log_regexes(args: &[Arg]) -> Vec<usize> {
    let at = subcommand(args);
    let Some(name) = args.get(at) else {
        return Vec::new();
    };
    let found = match name.text.as_str() {
        _ if args[..at].iter().any(|arg| arg.moves) => Vec::new(),
        "log" => pickaxe(&args[at..], "GS", GIT_LOG_REGEXES),
        "diff" => pickaxe(&args[at..], "G", &[]),
        _ => Vec::new(),
    };
    found.into_iter().map(|i| i + at).collect()
}

/// Where the subcommand is among `args`, a `git` command's: the first past git's own options and
/// their values. Past the end if there is none.
fn subcommand(args: &[Arg]) -> usize {
    let mut at = 1;
    while let Some(arg) = args.get(at).filter(|arg| arg.text.starts_with('-')) {
        let valued = GIT_VALUES.contains(&arg.text.as_str());
        at += if valued { 2 } else { 1 };
    }
    at
}

/// Whether `arg` has `git grep`'s `-O`, perhaps after other short options: the rest of the
/// argument names a program, and holds no more options (`-Om`).
fn opens_pager(arg: &Arg) -> bool {
    arg.text.strip_prefix('-').is_some_and(|options| {
        let valued = |c: char| c == 'O' || c == '-' || GIT_GREP_SHORT.contains(c);
        options.chars().find(|&c| valued(c)) == Some('O')
    })
}

/// Which of `args`, a `git log` or `git diff` command's from its subcommand on, hold the value of
/// one of the short options `patterns` or the long options `regexes`. None from the first `--` on,
/// which git looks for before it reads any option, nor from `--end-of-options` on, past which
/// `git diff --no-index` reads `-G` as a path, and none in a command with a long option cut short,
/// as in [`searched`], or with one that takes a value after others in one argument (`-pS`): it may
/// take the next.
fn pickaxe(args: &[Arg], patterns: &str, regexes: &[&str]) -> Vec<usize> {
    let mut found = Vec::new();
    let end = args
        .iter()
        .position(|arg| matches!(arg.text.as_str(), "--" | "--end-of-options"));
    let end = end.unwrap_or(args.len());
    let mut i = 1;
    while i < end {
        let arg = args[i].text.as_str();
        if let Some(name) = arg.strip_prefix("--") {
            let attached = name.split_once('=').map(|(name, _)| name);
            if attached.is_some_and(|name| regexes.contains(&name)) {
                found.push(i);
            } else if GIT_LOG_LONG.contains(&name) {
                i += 1;
                if regexes.contains(&name) && i < end {
                    found.push(i);
                }
            } else if !GIT_LOG_FLAGS.contains(&name)
                && GIT_LOG_LONG.iter().any(|option| option.starts_with(name))
            {
                return Vec::new();
            }
        } else if let Some(options) = arg.strip_prefix('-') {
            match options.chars().next() {
                Some(option) if GIT_LOG_SHORT.contains(option) => {
                    if arg.len() == 2 {
                        i += 1;
                    }
                    if patterns.contains(option) && i < end {
                        found.push(i);
                    }
                }
                _ if options.contains(|c| GIT_LOG_SHORT.contains(c)) => return Vec::new(),
                _ => {}
            }
        }
        i += 1;
    }
    found
}

/// Which of `args`, a `findstr` command's, hold its strings: each `/C:` with its string, or
/// without `/C:` and `/G:`, its first argument that isn't an option (as `/R` reads it too). A
/// switch's value follows its letter and a colon, after other switches too (`/IC:x`, `/SG:f`).
fn findstr(args: &[Arg]) -> Vec<usize> {
    let lower: Vec<String> = args.iter().map(|arg| arg.text.to_lowercase()).collect();
    let option = |i: usize| lower[i].starts_with(['/', '-']);
    let valued = |i: usize| {
        let (switches, _) = lower[i].split_once(':')?;
        option(i).then(|| switches.chars().last()).flatten()
    };
    let strings: Vec<usize> = (1..args.len())
        .filter(|&i| valued(i) == Some('c'))
        .collect();
    if !strings.is_empty() || (1..args.len()).any(|i| valued(i) == Some('g')) {
        return strings;
    }
    (1..args.len()).find(|&i| !option(i)).into_iter().collect()
}

/// Which of `args`, a `Select-String` command's, hold the value of its `-Pattern` (`-Patt` and
/// longer, as PowerShell takes a parameter's name), with each item of a list (`'\d+', '\s'`).
/// None after `--`, past which PowerShell reads no parameter's name.
fn select_string(args: &[Arg]) -> Vec<usize> {
    let mut found = Vec::new();
    for (i, arg) in args.iter().enumerate().skip(1) {
        if arg.lead == '-' && arg.text == "--" {
            break;
        }
        let lower = arg.text.to_lowercase();
        let (name, attached) = lower
            .split_once(':')
            .map_or((lower.as_str(), false), |(name, _)| (name, true));
        if arg.lead != '-' || name.len() < "-patt".len() || !"-pattern".starts_with(name) {
            continue;
        }
        let mut at = if attached { i } else { i + 1 };
        found.push(at);
        while args.get(at).is_some_and(|arg| arg.listed) {
            at += 1;
            found.push(at);
        }
    }
    found
}

/// Which of `args`, a `Select-String` command's, hold its pattern given without `-Pattern`: the
/// first with no parameter's name, with each item of a list. None with a `-Pattern`, however cut
/// short, as the first is then a file, nor past a parameter this doesn't know, which may take it.
fn unnamed_pattern(args: &[Arg]) -> Vec<usize> {
    // A parameter's name, and whether its value is the next argument (`-Path x`, `-Path: x`).
    let parameter = |arg: &Arg| {
        let lower = arg.text.to_lowercase();
        let rest = lower
            .strip_prefix(DASHES)
            .filter(|_| DASHES.contains(&arg.lead))?;
        let (name, value) = rest.split_once(':').unwrap_or((rest, ""));
        Some((name.to_owned(), value.is_empty()))
    };
    let named = |arg: &Arg| parameter(arg).is_some_and(|(name, _)| "pattern".starts_with(&name));
    if args.iter().skip(1).any(named) {
        return Vec::new();
    }
    let list_end = |mut at: usize| {
        while args.get(at).is_some_and(|arg| arg.listed) {
            at += 1;
        }
        at
    };
    let mut i = 1;
    while let Some(arg) = args.get(i) {
        match parameter(arg) {
            None => return (i..=list_end(i)).collect(),
            Some((name, _)) if SELECT_STRING_SWITCHES.contains(&name.as_str()) => i += 1,
            Some((name, apart)) if SELECT_STRING_VALUES.contains(&name.as_str()) => {
                i = list_end(i + usize::from(apart)) + 1;
            }
            Some(_) => break,
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of each part of `text` that [`spans`] finds a pattern in.
    fn patterns(text: &str) -> Vec<&str> {
        spans(text).into_iter().map(|span| &text[span]).collect()
    }

    /// #4926: what `echo` prints to no other command is no path, as Git Bash is given `'///'`.
    #[test]
    fn a_quoted_word_is_only_printed_where_no_other_command_takes_it() {
        let only_printed = |text: &str| {
            let at = text.find("//").unwrap();
            printed(text).iter().any(|span| span.contains(&at))
        };
        for text in [
            "echo '///'",
            "ls; echo \"//\"",
            "ls && echo '//' || ls",
            "echo a '///' > notes.txt",
            "echo '//' 2>/dev/null; ls",
            "echo '//' 2>&1; ls",
            "echo '//' >&2; ls",
            "docker exec x; echo '//'",
            "if true; then ls; fi; echo '//'",
            "echo '//'; ls $_x",
        ] {
            assert!(only_printed(text), "{text}");
        }
        for text in [
            "ls '//'",
            "./echo '//'",
            "echo '//' | xargs ls",
            "echo '//' 2>/dev/null | xargs ls",
            "echo '//' > >(xargs ls)",
            "echo a > '//'",
            "x $(echo '//')",
            "x=$(true; echo '//'; true); ls $x",
            "(true; echo '//'; true) | xargs ls",
            "{ true; echo '//'; true; } | xargs ls",
            "echo `ls '//' a`",
            "printf -v x '//'; ls $x",
            "echo '//' > a.txt; xargs ls < a.txt",
            "echo '//' > 1; xargs ls < 1",
            "echo '//' &> 1; xargs ls < 1",
            "echo '//' > 256; xargs ls < 256",
            "exec 3>a.txt; echo '//' >&3; xargs ls < a.txt",
            "exec > a.txt; echo '//'; xargs ls < a.txt",
            "echo() { ls $1; }; echo '//'",
            "echo '//'; ls $_",
            "echo '//'; ls ${_}",
            "if true; then :; echo '//'; fi | xargs ls",
            "if true; then :; echo '//'; fi > a.txt; xargs ls < a.txt",
            "for i in a; do :; echo '//'; done | xargs ls",
            "alias echo=ls; echo '//'",
            "echo a; ls '//'",
            "# echo '//'",
        ] {
            assert!(!only_printed(text), "{text}");
        }
    }

    /// #4926: which commands surely ran wherever a later one does, and in the shell itself: a line
    /// end after an `&&` goes on with its list, and a single `&` puts all of one in another shell.
    #[test]
    fn a_command_surely_ran_only_where_its_list_and_shell_say_so() {
        let surely = |text: &str| -> Vec<String> {
            let plain = plain_commands(text).into_iter();
            let words = plain
                .filter(|it| !it.skippable)
                .map(|it| it.words.join(" "));
            words.filter(|it| it.starts_with("cd")).collect()
        };
        for (text, expected) in [
            ("cd a && x && cd b", vec!["cd a", "cd b"]),
            ("cd a && x; y", vec!["cd a"]),
            ("x | y && cd a && z", vec!["cd a"]),
            ("x && cd a; y", vec![]),
            ("x && cd a || y", vec![]),
            ("x || cd a; y", vec![]),
            ("x &&\ncd a; y", vec![]),
            ("x |\n\ncd a; y", vec![]),
            ("x;\ncd a; y", vec!["cd a"]),
            ("cd a && x & y", vec![]),
            ("cd a && x &\ny", vec![]),
            ("cd a; x & y", vec!["cd a"]),
            ("cd a && x &> log; y", vec!["cd a"]),
            ("cd a && x 2>&1; y", vec!["cd a"]),
            ("cd a | x; y", vec![]),
            ("(cd a); y", vec![]),
            ("cd a && (x) & y", vec![]),
            ("cd a || x & y", vec![]),
            ("cd a && { x; } & y", vec![]),
            ("cd a && $(x) & y", vec![]),
            ("cd a && x \"$(z)\" & y", vec![]),
            ("cd a && (x); y", vec!["cd a"]),
            ("cd a && (x & y); z", vec!["cd a"]),
            ("cd a; (x) & y", vec!["cd a"]),
            ("cd a; { (x) & y; } & z", vec!["cd a"]),
            ("cd a; { () & x; } & y", vec![]),
            ("cd a && x \"$(z)\"; w & y", vec!["cd a"]),
            ("cd a && x # b & c\ny", vec!["cd a"]),
        ] {
            assert_eq!(surely(text), expected, "{text:?}");
        }
        // PowerShell has no such commands, and calls one after a `= &`.
        let posix = [
            ("cd a && x= & y", vec![]),
            ("cd a && x b= & y", vec![]),
            ("cd a && if b; then x; fi & y", vec![]),
            ("cd a && if b; then x \"$(z)\"; fi & y", vec![]),
            ("cd a; if b; then x & fi; y", vec!["cd a"]),
            ("cd a && x <<'E' &\nb\nE\ny", vec![]),
            ("cd a && x <<'E'\nb & c\nE\ny", vec!["cd a"]),
        ];
        for (text, expected) in posix.into_iter().filter(|_| !cfg!(windows)) {
            assert_eq!(surely(text), expected, "{text:?}");
        }
    }

    /// #4926: only the folders that a `mkdir` of the shell's own surely makes, which no command reads.
    #[test]
    fn only_a_mkdirs_own_arguments_are_folders_it_makes() {
        let makes = |text: &str| {
            let at = text.find("$d/").unwrap();
            made_folders(text).iter().any(|span| span.contains(&at))
        };
        for text in ["mkdir $d/b", "x; mkdir -p \"$d/b\"", "x && mkdir a $d/b"] {
            assert!(makes(text), "{text}");
        }
        for text in [
            "ls $d/b",
            "mkdir a; ls $d/b",
            "mkdir a < $d/b",
            "mkdir $(ls $d/b)",
            "./mkdir $d/b",
            "x | mkdir $d/b",
            "(mkdir $d/b)",
            "mkdir $d/b; cat $_/x",
            "mkdir $d/b; cat ${_}/x",
            "mkdir() { ls $1; }; mkdir $d/b",
            "alias mkdir=ls; mkdir $d/b",
        ] {
            assert!(!makes(text), "{text}");
        }
    }

    #[test]
    fn finds_the_pattern_of_each_command_that_takes_one() {
        // A POSIX shell keeps a comma in its word.
        let list = if cfg!(windows) {
            vec![r"'\d+'", r"'\s'"]
        } else {
            vec![r"'\d+',"]
        };
        for (command, expected) in [
            (r"Select-String -Pattern '\d+', '\s' notes.txt", list),
            (r"sls -patt:'\d' x", vec![r"-patt:'\d'"]),
            (r"rg -n 'fn \w+_idle' src", vec![r"'fn \w+_idle'"]),
            (r"rg -g '*.rs' -e '\(' -e x src", vec![r"'\('", "x"]),
            (r"rg --regexp='\(' -- src", vec![r"--regexp='\('"]),
            (r"grep -ie '\.x' src", vec![r"'\.x'"]),
            (r"GREP.EXE -A 3 '\.x' src", vec![r"'\.x'"]),
            (r"& 'rg' '\.x' src", vec![r"'\.x'"]),
            (r"rg '\.x' src 2>&1 > out.txt", vec![r"'\.x'"]),
            (r#"findstr /R /S "\.x \(" src/*.rs"#, vec![r#""\.x \(""#]),
            (
                r#"findstr /C:"\.x" /ic:"\y" src/*.rs"#,
                vec![r#"/C:"\.x""#, r#"/ic:"\y""#],
            ),
            (r"x | rg -n '\w+' src", vec![r"'\w+'"]),
        ] {
            assert_eq!(patterns(command), expected, "{command}");
        }
    }

    /// #4456: git's searches, past git's own options, with no revision, path or other option's
    /// value taken for the pattern, and none where `git` may be something else.
    #[test]
    fn finds_the_pattern_of_gits_searches_and_none_of_their_other_operands() {
        for (command, expected) in [
            (r"git grep -n -E '\.x' HEAD -- src", vec![r"'\.x'"]),
            (r"git --no-pager -C src -c a.b=c grep '\.x'", vec![r"'\.x'"]),
            (r"git grep -- '\.x' src", vec![r"'\.x'"]),
            (r"git grep -m 1 -ie '\.x' y", vec![r"'\.x'"]),
            (r"git grep -e'\.x' y", vec![r"-e'\.x'"]),
            (r"git grep --regexp '\.x' y", vec![r"'\.x'"]),
            (r"git grep --regexp='\.x' y", vec![r"--regexp='\.x'"]),
            (
                r"git grep -e '\.x' --and '(' -e '\.y' -e z ')' w",
                vec![r"'\.x'", r"'\.y'", "z"],
            ),
            (
                r"git log --stat -n 5 -G '\.x' -S'\.y' z",
                vec![r"'\.x'", r"-S'\.y'"],
            ),
            (r"git diff --color -G '\.x' HEAD", vec![r"'\.x'"]),
            (
                r"git grep '\.x' src; rg '\.y' src",
                vec![r"'\.x'", r"'\.y'"],
            ),
            (r"cd D:\git\x; git grep '\.x'", vec![r"'\.x'"]),
            (r"git grep --end-of-options '\.x' src", vec![r"'\.x'"]),
            (r"git grep --or '\.x' '('", vec![r"'\.x'"]),
            (r"git grep --end-of-options -e '\.x'", vec!["-e"]),
            (r"git grep '(' '\.x'", vec![]),
            (r"git grep ')' '\.x'", vec![]),
            (r"git grep --and '\.x'", vec![]),
            (r"git grep --not '\.x'", vec![]),
            (r"git grep --an '\.x'", vec![]),
            (r"git diff --no-index --end-of-options -G '\.x'", vec![]),
            (
                r"git log -G '\.x' --end-of-options -G '\.y'",
                vec![r"'\.x'"],
            ),
            (r"git grep -f '\.x' '\.y'", vec![]),
            (r"git grep -Om '\.x' '\.y'", vec![]),
            (r"git grep $x '\.x'", vec![]),
            (r"git log --author -G '\.x'", vec![]),
            (r"git log --auth -G '\.x'", vec![]),
            (r"git log -G -- -G '\.x'", vec![]),
            (r"git diff -S -G '\.x'", vec![]),
            (r"git diff -pS -G '\.x'", vec![]),
            (r"git diff -p -U3 -G '\.x'", vec![r"'\.x'"]),
            (r"git --shallow-file log blame -S '\.x'", vec![]),
            (r"git show -G '\.x'", vec![]),
            (r"git -C grep log '\.x'", vec![]),
            (r"./git grep '\.x'", vec![]),
            (r"Set-Alias git gc; git grep '\.x'", vec![]),
            (r"Set-Alias git sal; git rg gc; rg '\.x'", vec![]),
            (r"Set-Alias -Name ('git') -Value gc; git grep '\.x'", vec![]),
            (r"sal ('g' + 'it') gc; git grep '\.x'", vec![]),
            (r"$null = New-Alias $name gc; git grep '\.x'", vec![]),
            (r"Import-Csv a.csv | Set-Alias; git grep '\.x'", vec![]),
            (r"New-Item alias:$name -Value gc; git grep '\.x'", vec![]),
            (
                r"cd alias:; New-Item ('git') -Value gc; git grep '\.x'",
                vec![],
            ),
            (r"Set-Alias ll gci; git grep '\.x'", vec![r"'\.x'"]),
            (r"rg 'alias:' $dir; git grep '\.x'", vec![r"'\.x'"]),
            (r"New-Item alias:\git -Value gc; git grep '\.x'", vec![]),
            (r"git() { cat $2; }; git grep '\.x'", vec![]),
            (r"$function:git = { gc $args[1] }; git grep '\.x'", vec![]),
            (r"${function:git} = { gc $args[1] }; git grep '\.x'", vec![]),
            (r"$Alias:git='gc'; git grep '\.x'", vec![]),
            (r"$function:x = 'y'; git grep '\.x'", vec![r"'\.x'"]),
        ] {
            assert_eq!(patterns(command), expected, "{command}");
        }
    }

    /// #4926: a search's pattern may hold a `<<`, as a merge conflict's first line does, and a
    /// here-document still has none.
    #[test]
    fn a_pattern_with_the_marks_of_a_merge_conflict_opens_no_here_document() {
        let marks = r#"grep -n "^<<<<<<<\|^=======\|^>>>>>>>" docs/commands.md"#;
        assert_eq!(patterns(marks), [r#""^<<<<<<<\|^=======\|^>>>>>>>""#]);
        for command in [
            "cat <<E; grep '<<\\|x' a\nE",
            "grep '<<\\|x' a <<E\nE",
            "grep '<<\\|x\n' a",
        ] {
            assert_eq!(patterns(command), Vec::<&str>::new(), "{command}");
        }
    }

    /// #4926: a quoted `..` is only shown where it is a statement whose output nothing takes.
    #[test]
    fn a_quoted_dotdot_is_only_shown_where_nothing_takes_its_statements_output() {
        let only_shown = |text: &str| !shown(text, &super::super::quoted_strings(text)).is_empty();
        for text in [
            "1 | ForEach-Object { $_; '..' }",
            "1 | % {\n  '..'\n}",
            "1 | % { 2 | % { \"..\" }; 3 }; ls src",
            "$y = 1; 1 | % { '..'; $_ }",
            "$x; '..'",
        ] {
            assert!(only_shown(text), "{text}");
        }
        for text in [
            "ls '..'",
            "ls 'a;' '..'",
            "ls `; '..'",
            "'..' | ls",
            "'..'\n| ls",
            "1 | % { '..' } | ls",
            "1 | % { '..' }\n| ls",
            "1 | % { $_; ls '..' }",
            "1 | % { '..' } > a.txt; ls (gc a.txt)",
            "1 | % { '..' } -ov x; ls $x",
            "$x = 1 | % { '..' }; ls $x",
            "$x = 1 | % { 2 | % { '..' } }; ls $x",
            "$x = 1 # ;\n| % { '..' }; ls $x",
            "ls (1 | % { '..' })",
            "ls $(1; '..')",
            "1 | ls -Path { '..' }",
            "& { 1; '..' } | ls",
            "function f { 1; '..' }; ls (f)",
            "Set-Alias % ls -Force; 1 | % { '..' }",
            "function ForEach-Object { ls $args }; 1 | ForEach-Object { '..' }",
            "$PSDefaultParameterValues['%:OutVariable']='x'; 1 | % { '..' }; ls $x",
            "1 | % { '..'",
        ] {
            assert!(!only_shown(text), "{text}");
        }
    }

    /// PowerShell's operators are operators only where its expression is, and only on Windows,
    /// where the shell is PowerShell: a POSIX shell runs `$x -split y` as the command in `$x`.
    #[test]
    fn finds_a_powershell_operators_pattern_only_in_its_expression_on_windows() {
        for (command, expected) in [
            (r"$x -replace '\s+', ' '", vec![r"'\s+'"]),
            (r"$y = $x -replace '\d', ''", vec![r"'\d'"]),
            (r"gc a | % { $_ -CMatch '\d' }", vec![r"'\d'"]),
            (r"if (('a b' -split '\s')) { }", vec![r"'\s'"]),
            (r"$x -replace 'a', 'b' -match '\w'", vec!["'a'", r"'\w'"]),
        ] {
            let expected = if cfg!(windows) { expected } else { Vec::new() };
            assert_eq!(patterns(command), expected, "{command}");
        }
    }

    #[test]
    fn files_pattern_files_and_quoting_it_may_misread_hold_no_pattern() {
        let commands = [
            r"rg -f pats.txt \x",
            r"grep --file=pats.txt \x",
            r#"findstr /G:"\x" /R \y"#,
            r"findstr /IG:\x /R \y",
            r"Select-String -NotMatch x \y",
            r"type -match \x",
            r"rg `' \x `'",
            r#"rg \" \x \""#,
            r#"rg "$(gc \x)" src"#,
            r"rg --% 'x \y '",
            r"rg '\x",
            "rg \u{2018}x' \\x '\u{2019}",
            r"rg -x ; \y",
            // A here-string, or a quote a comment opens, over lines that run as commands.
            "rg @'\n'\n'@ src\ngc \\x\n# '",
            "rg #'\ngc \\x #'",
            // An option cut short, one missing from the list, and a value of `-e` that a grep
            // stopping at its first file reads as a file.
            r"grep --fil \x src",
            r"rg --hostname-bin \x",
            r"grep x -e \y",
            // A search that takes no pattern, only the paths it lists.
            r"rg --files \x",
            r"rg -n --type-list \x",
            // What a shell may expand into other words.
            "rg /etc/pass* src",
            "rg $p src",
            // What may give the arguments of a search other roles: a variable, a splat, a
            // value in parentheses or braces, words past a redirection's target, and past `--`
            // a `-Pattern` that is no parameter's name.
            r"grep -m $opts '\x'",
            r"grep '\x' $a pats.txt",
            r#"rg '\x' "$a" pats.txt"#,
            r"rg @a '\x'",
            r"rg '\x' ('-f') pats.txt",
            r"rg '\x' {-f,pats.txt}",
            r"rg '\x' >out -f pats.txt",
            r"Select-String -- -Pattern '\x'",
            // Doubled quotes, which PowerShell may pass on as quotes.
            r#"rg "a"" \x ""b c" src"#,
        ];
        for command in commands {
            assert_eq!(patterns(command), Vec::<&str>::new(), "{command}");
        }
        if !cfg!(windows) {
            // A POSIX shell takes out a backslash and what it escapes, keeps a comma in its
            // word, and may match a name such as `-f` where a word starts with a wildcard.
            for command in [
                r"rg -e x\ -e '\y'",
                r"grep -e, '\x'",
                r"grep --fi\le '\x'",
                r"grep '\x' *",
            ] {
                let found = patterns(command);
                assert!(
                    !found.iter().any(|p| p.contains(r"\x") || p.contains(r"\y")),
                    "{command}: {found:?}"
                );
            }
        }
    }

    /// A word that looks like a search's name may be no command of its own: a redirection's
    /// target, a word after an escape, a line continuation or a comma, a `{ ... }` handed to a
    /// command as text, a here-document's line, or a search made something else.
    #[test]
    fn a_search_that_may_not_run_as_one_has_no_pattern() {
        let mut commands = vec![
            r"gc >rg \x",
            r"cat <rg \x",
            r"cat }rg \x",
            r"cat $(echo)rg \x",
            r"cmd /c {rg 'x \y '}",
            r"cmd /c ({rg 'x \y '})",
            r"cmd /c {(rg 'x \y ')}",
            r"cat x \; rg \y",
            "cat x `; rg \\y",
            "cat x,\nrg \\y",
            "cat \\\nrg \\y",
            "cat `\r\nrg \\y",
            "python3 <<EOF\nrg ='\\x'\nEOF",
            r"function rg { gc $args[0] }; rg \x",
            r"rg() { cat $1; }; rg \x",
            r"Set-Alias rg gc; rg \x",
            r"Set-Alias -Name ('rg') -Value gc; rg \x",
            r"$function:rg = { gc $args[0] }; rg \x",
            r"${alias:rg} = 'gc'; rg \x",
            r"alias grep=cat; grep \x",
            r"$x = cmd /c type -split '\x'",
            r#"$x cat -- -match "\x""#,
            r"& $x -split '\x'",
            r"cmd /c type $(echo) -split '\x'",
            // A redirection's `&` or `|`, a string rather than a command, a program in a folder,
            // and what may change which program a name runs.
            r"cat >&rg '\x'",
            r"cat >|rg '\x'",
            r"gc @('rg', '\x')",
            r#"gc ("rg", '\x')"#,
            r"./rg '\x'",
            r"/usr/bin/rg '\x'",
            r"C:\tools\rg.exe '\x'",
            r#"$env:PATH = ".;$env:PATH"; rg '\x'"#,
            r"PATH=.:$PATH; rg '\x'",
            r"[Environment]::SetEnvironmentVariable('Path', '.'); rg '\x'",
            r". ./x.ps1; rg '\x'",
            r"iex $s; rg '\x'",
        ];
        if cfg!(windows) {
            // PowerShell holds a `{ ... }` at a statement's start as a value, which it may pipe
            // to another shell as text.
            commands.push(r"{rg 'x \y '} | cmd");
        }
        for command in commands {
            let found = patterns(command);
            assert!(
                !found.iter().any(|p| p.contains(r"\x") || p.contains(r"\y")),
                "{command}: {found:?}"
            );
        }
    }
}
