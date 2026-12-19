//! The words of a shell command that hold a regex pattern rather than a path it reads, for
//! [`super::Workspace::check_command`] (#3220): on Windows a pattern such as `\s+` reads as a
//! path from the drive's root, outside every workspace.

use std::ops::Range;

/// PowerShell's operators whose right operand is a regex.
const OPERATORS: &[&str] = &[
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
const CURLY_QUOTES: [char; 8] = [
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
    /// Whether a shell may split it otherwise than this reads it: an escaped (`` `' ``, `\"`)
    /// or curly quote, one left open, a quote over several lines (a here-string, or one a
    /// comment opens), a `"` that PowerShell may pass on unescaped (`"a"" \x ""b"` too), a
    /// subexpression (`$(...)`, `${...}`) that runs or reads something of its own, or in a POSIX
    /// shell a backslash outside quotes, which it takes out with what it escapes (`--fi\le`,
    /// `x\ -e`).
    unsure: bool,
    /// Whether a shell may expand it into other words: it has a wildcard (`*`, `?`, `[`) or a
    /// variable (`$`) outside quotes.
    expands: bool,
    /// Whether a shell may make it other arguments, or an option, so that the arguments of a
    /// program take other roles than this reads: a variable (`$x`, in double quotes too, which
    /// PowerShell may pass on with its quotes), a PowerShell splat or array (`@x`), or in a
    /// POSIX shell a wildcard where it starts (`*`, `-*`), which may match a name such as `-f`.
    moves: bool,
}

/// A part of a command that runs as a command of its own: between `;`, `|`, `&`, parentheses,
/// braces, redirections and line ends that no quote holds.
struct Segment {
    /// What opened it, `None` at the command's start.
    opener: Option<char>,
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
/// -Pattern` and the pattern of `rg`, `grep` and `findstr`. A word of the command in one of
/// them isn't read as a path. The files those commands search and the pattern files they read
/// (`-f`, `/G:`) are in none. Best effort, as the check it serves: a part of the command that
/// this may read otherwise than its shell ([`Arg::unsure`], [`Segment::opaque`], PowerShell's
/// `--%`, a here-document) has none, nor a search whose arguments may take other roles than
/// this reads ([`Arg::moves`], [`continues`]), one that may be another program ([`invoked`]),
/// nor a command that may make a search something else ([`redefines`]).
pub(super) fn spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    // A here-document's lines are what a command reads, not commands of their own.
    if text.contains("<<") {
        return spans;
    }
    let segments = segments(text);
    if redefines(&segments) {
        return spans;
    }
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
            Some("rg" | "grep" | "findstr") if moved => Vec::new(),
            Some("rg") => searched(args, RG_SHORT, RG_LONG),
            Some("grep") => searched(args, GREP_SHORT, GREP_LONG),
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

/// Whether `word`, a word of a shell command without its quotes, is a regex rather than a path
/// from the drive's root on Windows: a class's or a word boundary's escape (`\s`, `\S`, `\d`,
/// `\w`, `\b`) and then what only a regex has after it (`\s+`, `\d{2}`, `\w|`), with no `..` that
/// would lead out of the folder it names (`\s+\..\Windows`), nor a wildcard (`*`, `?`, `[`) that
/// may match a path (`\w*\win.ini`). `\Windows\win.ini` is a path.
pub(super) fn regex_word(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next() == Some('\\')
        && chars.next().is_some_and(|c| "sSdwb".contains(c))
        && chars.next().is_some_and(|c| "+](){}|^$".contains(c))
        && !word.contains("..")
        && !word.contains(['*', '?', '['])
}

/// The parts of the shell command `text` ([`Segment`]) and their arguments, with `'` and `"`
/// quoting as PowerShell and POSIX shells read them.
fn segments(text: &str) -> Vec<Segment> {
    let mut segments = vec![Segment {
        opener: None,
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
        arg.unsure |= raw.contains(['`', '\n', '\r'])
            || raw.contains(CURLY_QUOTES)
            || ["\\\"", "\\'", "$(", "${", "\"\""]
                .iter()
                .any(|s| raw.contains(s))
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

/// Whether the command may make one of [`SEARCHES`] run something else: it names one after a
/// command's name (`function rg`, `Set-Alias rg gc`, `alias grep=cat`), defines one as a POSIX
/// shell's function (`rg() { ...; }`), changes `PATH`, where the shell finds a program
/// (`$env:PATH = ".;$env:PATH"`, `PATH=.:$PATH`, `SetEnvironmentVariable('Path', ...)`), or
/// runs code that may define one ([`LOADERS`]).
fn redefines(segments: &[Segment]) -> bool {
    let search = |word: &str| SEARCHES.contains(&word.strip_suffix(".exe").unwrap_or(word));
    let path = |lower: &str| {
        lower.split(',').any(|word| word == "path")
            || ["path=", "path+=", "env:path"]
                .iter()
                .any(|s| lower.contains(s))
    };
    segments.iter().enumerate().any(|(i, segment)| {
        let named = segment.args.iter().skip(1).any(|arg| {
            let lower = arg.text.to_lowercase();
            lower.split(['\\', '/', ':', '=']).any(search)
        });
        let defined = segment.args.len() == 1
            && search(&command(&segment.args[0]))
            && segments
                .get(i + 1)
                .is_some_and(|next| next.opener == Some('('));
        let paths = segment
            .args
            .iter()
            .any(|arg| path(&arg.text.to_lowercase()));
        let loads = segment
            .args
            .first()
            .is_some_and(|first| LOADERS.contains(&command(first).as_str()));
        named || defined || paths || loads
    })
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
    let lower = arg.text.to_lowercase();
    let name = lower.rsplit(['\\', '/']).next().unwrap_or_default();
    name.strip_suffix(".exe").unwrap_or(name).to_owned()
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
/// `short` and `long` are its options that take a value. A value of `-e` after an argument that
/// isn't an option is none, as a grep that stops reading options there (`POSIXLY_CORRECT`)
/// reads it as a file, and none is in a command with a long option cut short (`--fil`), which
/// GNU's grep takes for the option it starts, nor in one that takes no pattern (`rg --files`,
/// `rg --type-list`), whose arguments are all paths it reads.
fn searched(args: &[Arg], short: &str, long: &[&str]) -> Vec<usize> {
    let (mut found, mut positional) = (Vec::new(), Vec::new());
    let (mut given, mut options) = (false, true);
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].text.as_str();
        if !options || arg == "-" || !arg.starts_with('-') {
            positional.push(i);
        } else if arg == "--" {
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
            given |= matches!(name, "regexp" | "file");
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of each part of `text` that [`spans`] finds a pattern in.
    fn patterns(text: &str) -> Vec<&str> {
        spans(text).into_iter().map(|span| &text[span]).collect()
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

    #[test]
    fn a_regex_escape_then_a_regex_character_is_no_path() {
        for word in [r"\s+", r"\d+_x", r"\w{2}", r"\b$", r"\s|", r"\s+\.\d"] {
            assert!(regex_word(word), "{word}");
        }
        for word in [
            r"\Windows\win.ini",
            r"\s",
            r"\sx",
            r"\d\x",
            r"\x+",
            "s+",
            r"\s+\..\Windows\win.ini",
            r"\d*/../x",
            r"\w+\...",
            r"\w*\win.ini",
            r"\S*",
            r"\w?",
            r"\d+[0-9]",
        ] {
            assert!(!regex_word(word), "{word}");
        }
    }
}
