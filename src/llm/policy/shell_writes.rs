//! What a shell command writes. [`targets`] are the files a denied one plainly writes, for
//! [`super::Workspace::denied_command`] (#3975). Best effort: a word the shell would expand, or
//! one after a folder change it can't follow, names no file here, and a file the command only
//! reads is never one. [`only_written`] is the text a command puts in a file or prints and
//! surely doesn't run, for [`super::Workspace::check_command`] (#4822).

use std::ops::Range;
use std::path::PathBuf;

use super::patterns::CURLY_QUOTES;
use super::shell_places::{CHANGERS, in_temp};

/// The commands that print their arguments.
const PRINTERS: &[&str] = &["echo", "write", "write-output", "write-host"];
const POSIX_PRINTERS: &[&str] = &["echo", "printf"];

/// The commands that write a file and run nothing.
const WRITERS: &[&str] = &[
    "set-content",
    "add-content",
    "out-file",
    "tee-object",
    "tee",
];

/// The commands that take text from a pipe as text, and run nothing.
const TAKERS: &[&str] = &["out-null", "out-string", "out-host"];
const POSIX_TAKERS: &[&str] = &["cat", "head", "tail"];

/// The commands that only read, whatever their arguments. Text from a pipe may name their files.
const READERS: &[&str] = &[
    "get-content",
    "gc",
    "cat",
    "type",
    "get-childitem",
    "gci",
    "ls",
    "dir",
    "get-item",
    "get-filehash",
    "get-location",
    "pwd",
    "test-path",
    "select-string",
    "sls",
    "select-object",
    "select",
    "measure-object",
    "measure",
    "sort-object",
    "format-table",
    "format-list",
];
const POSIX_READERS: &[&str] = &["pwd", "ls", "wc", "grep", "diff", "stat", "true", "set"];

/// The commands that change the folder, or make or remove files, and run nothing.
const MAKERS: &[&str] = &[
    "set-location",
    "cd",
    "chdir",
    "sl",
    "push-location",
    "pushd",
    "pop-location",
    "popd",
    "new-item",
    "ni",
    "mkdir",
    "md",
    "remove-item",
    "rm",
    "del",
];
const POSIX_MAKERS: &[&str] = &["cd", "mkdir", "touch", "rm"];

/// Git's subcommands that run no hook.
const GIT_READERS: &[&str] = &[
    "status",
    "diff",
    "add",
    "log",
    "show",
    "grep",
    "ls-files",
    "rev-parse",
];

/// Cargo's subcommands that build, check or test what is there, and move no folder of it.
const CARGO_BUILDS: &[&str] = &[
    "build", "check", "clippy", "doc", "fmt", "nextest", "test", "b", "c", "d", "t",
];

/// Whether the command `name`, in lowercase, with `args` surely leaves every folder that is there
/// where it is and as it is: it only reads, prints, builds with cargo, writes a file, makes a
/// folder or goes into one.
pub(super) fn keeps_folders(name: &str, args: &[&str]) -> bool {
    // It may make a command's name another's: `Set-Content function:cd ...`.
    let defines = |arg: &&str| {
        let lower = arg.to_lowercase();
        ["function:", "alias:"].iter().any(|drive| {
            lower
                .match_indices(drive)
                .any(|(at, _)| at == 0 || lower[..at].ends_with([':', '\\']))
        })
    };
    if args.iter().any(defines) {
        return false;
    }
    match name {
        // A link may take the place of a folder that isn't there yet.
        "new-item" | "ni" => args.windows(2).any(|pair| {
            matches!(pair[0].to_lowercase().as_str(), "-itemtype" | "-type")
                && pair[1].eq_ignore_ascii_case("directory")
        }),
        "git" => args
            .iter()
            .find(|arg| **arg != "--no-pager")
            .is_some_and(|sub| GIT_READERS.contains(sub)),
        "rg" => !args.iter().any(|arg| arg.starts_with("--pre")),
        // Its own subcommands, which write in `target`: not what `cargo run` starts, nor an alias.
        "cargo" => {
            let args = match args {
                [toolchain, rest @ ..] if toolchain.starts_with('+') => rest,
                _ => args,
            };
            args.first().is_some_and(|sub| CARGO_BUILDS.contains(sub))
                && !args.iter().any(|arg| arg.starts_with("--config"))
        }
        "mkdir" | "md" | "export" => true,
        _ => [
            PRINTERS,
            POSIX_PRINTERS,
            WRITERS,
            TAKERS,
            POSIX_TAKERS,
            READERS,
            POSIX_READERS,
            CHANGERS,
        ]
        .iter()
        .any(|names| names.contains(&name)),
    }
}

/// Whether the command `name`, in lowercase, prints its arguments.
pub(super) fn prints(name: &str) -> bool {
    PRINTERS.contains(&name) || POSIX_PRINTERS.contains(&name)
}

#[derive(Debug, PartialEq)]
enum Token {
    /// A word, and whether the shell takes it as written.
    Word(String, bool),
    /// The next word is a file it writes.
    Write,
    /// The next word is a file or text it reads.
    Read,
    /// The next command starts.
    End,
}

/// The files `text` writes, as it names them, from the folder it starts in.
pub(super) fn targets(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut folder = PathBuf::new();
    let mut words: Vec<(String, bool)> = Vec::new();
    let mut tokens = tokens(text).into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word, plain) => words.push((word, plain)),
            Token::Read => {
                tokens.next_if(|next| matches!(next, Token::Word(..)));
            }
            Token::Write => {
                if let Some(Token::Word(word, true)) =
                    tokens.next_if(|next| matches!(next, Token::Word(..)))
                {
                    found.push(folder.join(word));
                }
            }
            Token::End => {
                let command = std::mem::take(&mut words);
                found.extend(written(&command).into_iter().map(|file| folder.join(file)));
                match new_folder(&command) {
                    Some(Some(to)) => folder.push(to),
                    // Every later name is from a folder this can't tell.
                    Some(None) => break,
                    None => {}
                }
            }
        }
    }
    found
        .into_iter()
        .map(|file| file.to_string_lossy().into_owned())
        .collect()
}

/// Where `command` changes the shell's folder to, `Some(None)` when that isn't plain.
fn new_folder(command: &[(String, bool)]) -> Option<Option<&str>> {
    let ((name, _), args) = command.split_first()?;
    match name.to_lowercase().as_str() {
        "cd" | "chdir" | "pushd" | "set-location" | "sl" => Some(match args {
            [(to, true)] if !to.starts_with('-') => Some(to.as_str()),
            _ => None,
        }),
        "popd" | "pop-location" | "push-location" => Some(None),
        _ => None,
    }
}

/// The files that `command`, a name and its arguments, writes by those arguments.
fn written(command: &[(String, bool)]) -> Vec<&str> {
    let Some(((name, _), args)) = command.split_first() else {
        return Vec::new();
    };
    let named = |options: &[&str]| {
        args.windows(2)
            .find(|pair| options.contains(&pair[0].0.to_lowercase().as_str()))
            .map(|pair| &pair[1])
    };
    let files = args.iter().filter(|(word, _)| !word.starts_with('-'));
    let written: Vec<_> = match name.to_lowercase().as_str() {
        "tee" | "tee-object" | "touch" | "truncate" | "rm" | "unlink" | "del" | "remove-item"
        | "mv" | "move-item" => files.collect(),
        "cp" => files.skip(1).last().into_iter().collect(),
        "copy-item" => named(&["-destination"]).into_iter().collect(),
        "set-content" | "add-content" | "clear-content" | "out-file" | "new-item" => {
            named(&["-path", "-literalpath", "-filepath"])
                .or_else(|| args.first().filter(|(word, _)| !word.starts_with('-')))
                .into_iter()
                .collect()
        }
        _ => Vec::new(),
    };
    written
        .into_iter()
        .filter(|(_, plain)| *plain)
        .map(|(word, _)| word.as_str())
        .collect()
}

fn tokens(text: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut word: Option<(String, bool)> = None;
    // The words that end the here-documents whose text starts on the next line.
    let mut documents: Vec<String> = Vec::new();
    let mut document_next = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let ends = c.is_whitespace()
            || ";|&()<>".contains(c)
            || (word.is_none() && matches!(c, '{' | '}' | '#'));
        if !ends {
            let (text, plain) = word.get_or_insert_with(|| (String::new(), true));
            match c {
                '\'' | '"' => {
                    while let Some(inner) = chars.next_if(|&next| next != c) {
                        if c == '"' && inner == '\\' && matches!(chars.peek(), Some('"' | '\\')) {
                            text.extend(chars.next());
                            continue;
                        }
                        *plain &= c == '\'' || !matches!(inner, '$' | '`');
                        text.push(inner);
                    }
                    chars.next();
                }
                '\\' if !cfg!(windows)
                    || chars
                        .peek()
                        .is_some_and(|&next| " '\"<>|&;()$".contains(next)) =>
                {
                    text.extend(chars.next());
                }
                _ => {
                    *plain &= !matches!(c, '$' | '`' | '*' | '?' | '[');
                    text.push(c);
                }
            }
            continue;
        }
        let last = word.take();
        if document_next && let Some((end, _)) = &last {
            documents.push(end.clone());
            document_next = false;
        }
        // `2>`, and PowerShell's `*>`, name a stream and not an argument.
        let stream = c == '>'
            && last
                .as_ref()
                .is_some_and(|(word, _)| word == "*" || word.parse::<u8>().is_ok());
        if !stream {
            found.extend(last.map(|(word, plain)| Token::Word(word, plain)));
        }
        match c {
            '>' => {
                chars.next_if(|&next| next == '>');
                chars.next_if(|&next| next == '|');
                let copies = chars.next_if(|&next| next == '&').is_some()
                    && chars
                        .peek()
                        .is_some_and(|&next| next == '-' || next.is_ascii_digit());
                found.push(if copies { Token::Read } else { Token::Write });
            }
            '<' => {
                let document = chars.next_if(|&next| next == '<').is_some()
                    && chars.next_if(|&next| next == '<').is_none();
                if document {
                    chars.next_if(|&next| next == '-');
                    document_next = true;
                }
                found.push(Token::Read);
            }
            '\n' => {
                found.push(Token::End);
                for end in documents.drain(..) {
                    loop {
                        let mut line = String::new();
                        while let Some(next) = chars.next_if(|&next| next != '\n') {
                            line.push(next);
                        }
                        if line.trim() == end || chars.next().is_none() {
                            break;
                        }
                    }
                }
            }
            '#' => while chars.next_if(|&next| next != '\n').is_some() {},
            '&' if chars.peek() == Some(&'>') => {}
            ';' | '|' | '&' | '(' | ')' | '{' | '}' => found.push(Token::End),
            _ => {}
        }
    }
    found.extend(word.map(|(word, plain)| Token::Word(word, plain)));
    found.push(Token::End);
    found
}

/// Where the shell command `text`, PowerShell's or a POSIX shell's, has text that it only puts in
/// a file or prints: what a quoted string, a here-string or a here-document holds. None unless
/// every command in `text` is one known to run nothing, as any other may run what was written,
/// and none where this can't surely read `text` as its shell does.
pub(super) fn only_written(text: &str, powershell: bool) -> Vec<Range<usize>> {
    let surely = || {
        let mut found = Vec::new();
        for pipeline in Reader::read(text, powershell)? {
            found.extend(texts(&pipeline, powershell)?);
        }
        Some(found)
    };
    surely().unwrap_or_default()
}

/// `text` with spaces for what is in `spans`, but for its line ends: every other character stays
/// where it is.
pub(super) fn blanked(text: &str, spans: &[Range<usize>]) -> String {
    let mut found = String::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        if matches!(c, '\n' | '\r') || !spans.iter().any(|span| span.contains(&at)) {
            found.push(c);
        } else {
            found.extend(std::iter::repeat_n(' ', c.len_utf8()));
        }
    }
    found
}

/// A word of a command, for [`only_written`].
struct Word {
    text: String,
    /// Where what its quotes hold is, if one pair of them holds all of it.
    quoted: Option<Range<usize>>,
    /// Whether the shell takes it as written.
    plain: bool,
    /// Whether PowerShell's comma goes on with a list after it.
    listed: bool,
}

/// A command of a pipeline.
#[derive(Default)]
struct Stage {
    words: Vec<Word>,
    /// The files its output is redirected to.
    targets: Vec<Word>,
    /// Where the text of its here-documents and here-strings (`<<<`) is.
    input: Vec<Range<usize>>,
}

/// A here-document whose text starts on the next line.
struct Document {
    end: String,
    /// Whether tabs may come before its end (`<<-`).
    tabs: bool,
    /// Whether the shell expands its text.
    expands: bool,
    /// The pipeline and the stage that read it.
    of: (usize, usize),
}

/// Reads a command into its pipelines. Strict: each step is `None` for what may be read otherwise
/// than its shell does, or may run a command of its own (`$(...)`, a block, a group).
struct Reader<'a> {
    text: &'a str,
    at: usize,
    powershell: bool,
    pipelines: Vec<Vec<Stage>>,
    documents: Vec<Document>,
}

impl<'a> Reader<'a> {
    fn read(text: &'a str, powershell: bool) -> Option<Vec<Vec<Stage>>> {
        // PowerShell ends a line at a lone `\r` too, and a POSIX shell keeps one in its word.
        let line_ends = if powershell {
            text.matches("\r\n").count()
        } else {
            0
        };
        if text.matches('\r').count() != line_ends || text.contains('\0') {
            return None;
        }
        let mut reader = Self {
            text,
            at: 0,
            powershell,
            pipelines: vec![vec![Stage::default()]],
            documents: Vec::new(),
        };
        while let Some(c) = reader.peek() {
            reader.token(c)?;
        }
        reader.documents.is_empty().then_some(reader.pipelines)
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.rest().starts_with(text);
        if found {
            self.at += text.len();
        }
        found
    }

    fn blanks(&mut self) {
        while self.eat(" ") || self.eat("\t") {}
    }

    fn stage(&mut self) -> &mut Stage {
        self.pipelines
            .last_mut()
            .and_then(|stages| stages.last_mut())
            .expect("a pipeline has a stage")
    }

    fn end(&mut self) {
        self.pipelines.push(vec![Stage::default()]);
    }

    fn token(&mut self, c: char) -> Option<()> {
        let rest = self.rest();
        match c {
            ' ' | '\t' | '\r' => self.at += 1,
            '\n' => {
                self.at += 1;
                self.end();
                self.read_documents()?;
            }
            ';' => {
                self.at += 1;
                self.end();
            }
            '#' => self.at += rest.find('\n').unwrap_or(rest.len()),
            '`' if self.powershell => {
                if !(self.eat("`\n") || self.eat("`\r\n")) {
                    return None;
                }
            }
            '\\' if !self.powershell && self.eat("\\\n") => {}
            '&' | '|' if self.eat("&&") || self.eat("||") => self.end(),
            '|' if !rest.starts_with("|&") => {
                self.at += 1;
                let stages = self.pipelines.last_mut()?;
                stages.push(Stage::default());
            }
            ',' if self.powershell => {
                self.at += 1;
                self.stage().words.last_mut()?.listed = true;
            }
            '>' => self.redirect()?,
            '<' if !self.powershell => self.input()?,
            // The stream a redirection is of (`2>`).
            '0'..='9' if rest[1..].starts_with('>') => self.at += 1,
            '*' if self.powershell && rest[1..].starts_with('>') => self.at += 1,
            _ => {
                let word = self.word()?;
                self.stage().words.push(word);
            }
        }
        Some(())
    }

    fn redirect(&mut self) -> Option<()> {
        self.at += 1;
        self.eat(">");
        if self.eat("&1") || self.eat("&2") {
            return self.at_end_of_word().then_some(());
        }
        self.blanks();
        let target = self.word()?;
        self.stage().targets.push(target);
        Some(())
    }

    fn input(&mut self) -> Option<()> {
        if self.eat("<<<") {
            self.blanks();
            let text = self.word()?.quoted;
            self.stage().input.extend(text);
            return Some(());
        }
        if !self.eat("<<") {
            self.at += 1;
            self.blanks();
            return self.word().map(|_| ());
        }
        let tabs = self.eat("-");
        self.blanks();
        let quote = ["'", "\""].into_iter().find(|quote| self.eat(quote));
        let rest = self.rest();
        let name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let end = &rest[..rest.find(|c| !name(c)).unwrap_or(rest.len())];
        self.at += end.len();
        if end.is_empty() || !quote.is_none_or(|quote| self.eat(quote)) || !self.at_end_of_word() {
            return None;
        }
        let of = (
            self.pipelines.len() - 1,
            self.pipelines.last()?.len().checked_sub(1)?,
        );
        self.documents.push(Document {
            end: end.to_owned(),
            tabs,
            expands: quote.is_none(),
            of,
        });
        Some(())
    }

    /// Reads the here-documents whose text starts here.
    fn read_documents(&mut self) -> Option<()> {
        for document in std::mem::take(&mut self.documents) {
            let start = self.at;
            let end = loop {
                let rest = self.rest();
                let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
                let at = self.at;
                self.at += line.len();
                let last = !self.eat("\n");
                let written = if document.tabs {
                    line.trim_start_matches('\t')
                } else {
                    line
                };
                if written == document.end {
                    break at;
                }
                // Nearly its end: a shell may read it so.
                if last || line.trim() == document.end {
                    return None;
                }
            };
            let text = &self.text[start..end];
            let runs = ["`", "$(", "${", "\\\n"].iter().any(|s| text.contains(s));
            if document.expands && runs {
                return None;
            }
            let (pipeline, stage) = document.of;
            self.pipelines[pipeline][stage].input.push(start..end);
        }
        Some(())
    }

    fn at_end_of_word(&self) -> bool {
        self.peek()
            .is_none_or(|c| " \t\r\n;|&<>(){}".contains(c) || (self.powershell && c == ','))
    }

    fn word(&mut self) -> Option<Word> {
        let start = self.at;
        let mut word = Word {
            text: String::new(),
            quoted: None,
            plain: true,
            listed: false,
        };
        if self.powershell && (self.eat("@'") || self.eat("@\"")) {
            word.plain = false;
            word.quoted = Some(self.here_string()?);
            return self.at_end_of_word().then_some(word);
        }
        let mut parts = 0;
        while !self.at_end_of_word() {
            let c = self.peek()?;
            if matches!(c, '\'' | '"') {
                word.quoted = Some(self.string(c, &mut word)?);
                parts += 1;
                continue;
            }
            // Bare text beside a quoted part.
            parts = 2;
            self.at += c.len_utf8();
            match c {
                // A command of its own, or PowerShell's escape.
                '`' => return None,
                '\\' if !self.powershell => {
                    let next = self.peek().filter(|&next| next != '\n')?;
                    self.at += next.len_utf8();
                    word.plain = false;
                    word.text.push(next);
                    continue;
                }
                '$' if self.rest().starts_with(['(', '{', '\'', '"']) => return None,
                // PowerShell reads other blanks, dashes and quotes as these.
                _ if self.powershell && (!c.is_ascii() || c.is_ascii_control()) => return None,
                _ => {}
            }
            word.plain &= !"$*?[~".contains(c) && !(c == '@' && word.text.is_empty());
            word.text.push(c);
        }
        let glued = parts > 1 && self.text[start..].starts_with(['\'', '"']);
        if self.at == start || (self.powershell && (glued || word.text == "--%")) {
            return None;
        }
        if parts > 1 {
            word.quoted = None;
        }
        Some(word)
    }

    /// Reads a quoted string, and where what it holds is.
    fn string(&mut self, quote: char, word: &mut Word) -> Option<Range<usize>> {
        self.at += 1;
        let start = self.at;
        loop {
            let c = self.peek()?;
            self.at += c.len_utf8();
            if c == quote {
                // PowerShell reads a doubled quote as one of the text.
                if !(self.powershell && self.peek() == Some(quote)) {
                    return Some(start..self.at - 1);
                }
                self.at += 1;
            } else if self.powershell && CURLY_QUOTES.contains(&c) {
                return None;
            } else if quote == '"' {
                let escape = if self.powershell { '`' } else { '\\' };
                if c == escape {
                    self.at += self.peek()?.len_utf8();
                    word.plain = false;
                } else if c == '`' || (c == '$' && self.rest().starts_with(['(', '{'])) {
                    return None;
                }
                word.plain &= c != '$';
            }
            word.text.push(c);
        }
    }

    /// Reads a PowerShell here-string past its `@'` or `@"`, and where its lines are.
    fn here_string(&mut self) -> Option<Range<usize>> {
        let quote = self.text[..self.at].chars().next_back()?;
        self.blanks();
        if !(self.eat("\n") || self.eat("\r\n")) {
            return None;
        }
        let start = self.at;
        for line in self.rest().split_inclusive('\n') {
            if line.starts_with(CURLY_QUOTES) && line.chars().nth(1) == Some('@') {
                return None;
            }
            if line.starts_with(quote) && line[1..].starts_with('@') {
                let text = start..self.at;
                self.at += 2;
                let held = &self.text[text.clone()];
                let runs = ["$(", "${", "`\n", "`\r\n"]
                    .iter()
                    .any(|s| held.contains(s));
                return (quote == '\'' || !runs).then_some(text);
            }
            self.at += line.len();
        }
        None
    }
}

/// Where `stages`, a pipeline, has text it only writes. `None` if one of its commands may run
/// something.
fn texts(stages: &[Stage], powershell: bool) -> Option<Vec<Range<usize>>> {
    let empty = |stage: &Stage| {
        stage.words.is_empty() && stage.targets.is_empty() && stage.input.is_empty()
    };
    if let [only] = stages
        && empty(only)
    {
        return Some(Vec::new());
    }
    let mut found = Vec::new();
    let mut assigned = false;
    for (i, stage) in stages.iter().enumerate() {
        let mut words = stage.words.as_slice();
        if powershell
            && i == 0
            && let [variable, equals, value @ ..] = words
            && equals.text == "="
        {
            if !assignable(variable) {
                return None;
            }
            assigned = true;
            words = value;
        }
        let (written, takes) = command(words, stage, i == 0, powershell)?;
        let is_text = |word: &Word| word.quoted.as_ref().is_some_and(|it| written.contains(it));
        let mut others = words
            .iter()
            .filter(|word| !is_text(word))
            .chain(&stage.targets);
        if others.any(names_git_folder) || !stage.targets.iter().all(|to| placed(to, powershell)) {
            return None;
        }
        if !takes {
            // The next command may take what it is handed for the names of files.
            found.clear();
        }
        found.extend(written);
    }
    // What a variable holds may be used as anything later.
    Some(if assigned { Vec::new() } else { found })
}

/// Where `words`, a command of a pipeline, its `first` or not, has text it writes, and whether it
/// takes what the pipe hands it as text. `None` if it may run something.
fn command(
    words: &[Word],
    stage: &Stage,
    first: bool,
    powershell: bool,
) -> Option<(Vec<Range<usize>>, bool)> {
    let (name, args) = words.split_first()?;
    let quoted = |words: &[Word]| -> Vec<Range<usize>> {
        words
            .iter()
            .filter_map(|word| word.quoted.clone())
            .collect()
    };
    if powershell && name.quoted.is_some() {
        // A string, or a list of them, on its own.
        let last = words.len() - 1;
        let list = words
            .iter()
            .enumerate()
            .all(|(i, word)| word.quoted.is_some() && word.listed == (i < last));
        return (first && list).then(|| (quoted(words), false));
    }
    if powershell && let Some(variable) = name.text.strip_prefix('$') {
        // Its value on its own: not `$x='...'`, nor `$x++`.
        let value = |c: char| c.is_ascii_alphanumeric() || "_:.".contains(c);
        let alone = first && args.is_empty() && variable.chars().all(value);
        return alone.then(|| (Vec::new(), false));
    }
    if !name.plain {
        return None;
    }
    let lower = name.text.to_lowercase();
    let name = if powershell { &lower } else { &name.text };
    let is = |list: &[&str], posix: &[&str]| {
        (if powershell { list } else { posix }).contains(&name.as_str())
    };
    if is(PRINTERS, POSIX_PRINTERS) {
        // `printf -v` gives a variable its text.
        let sets = |arg: &Word| arg.text.starts_with('-') || !(arg.plain || arg.quoted.is_some());
        if name == "printf" && args.first().is_none_or(sets) {
            return None;
        }
        let text = (!powershell || prints_all(args)).then(|| quoted(args));
        return Some((text.unwrap_or_default(), false));
    }
    if is(WRITERS, &[]) {
        return Some((written_values(name, args)?, true));
    }
    if is(TAKERS, POSIX_TAKERS) {
        return Some((stage.input.clone(), true));
    }
    let harmless = match name.as_str() {
        "tee" => {
            let placed = args.iter().all(|file| placed(file, powershell));
            return placed.then(|| (stage.input.clone(), true));
        }
        // The step's own temp folder, which Proofkin names before each command.
        "export" if !powershell => args.iter().all(|arg| {
            let (variable, _) = arg.text.split_once('=').unwrap_or_default();
            ["TMP", "TEMP", "TMPDIR"].contains(&variable)
        }),
        "git" => {
            let args = match args {
                [pager, rest @ ..] if pager.text == "--no-pager" => rest,
                _ => args,
            };
            // `git grep -O` opens files in a program, among other letters too (`-nO`).
            let runs = |arg: &Word| {
                let letters = arg.text.starts_with('-') && !arg.text.starts_with("--");
                !arg.plain || (letters && arg.text.contains('O')) || arg.text.starts_with("--op")
            };
            args.first()
                .is_some_and(|sub| GIT_READERS.contains(&sub.text.as_str()))
                && !args.iter().any(runs)
        }
        // `rg --pre` runs a program on each file.
        "rg" => args.iter().all(|arg| {
            arg.plain && !arg.text.starts_with("--pre") && !arg.text.starts_with("--hostname-bin")
        }),
        // After a pipe they may take the text for a path.
        _ if is(MAKERS, POSIX_MAKERS) => first && args.iter().all(|arg| placed(arg, powershell)),
        _ => is(READERS, POSIX_READERS),
    };
    harmless.then(|| (Vec::new(), false))
}

/// Whether one of PowerShell's [`PRINTERS`] surely prints every quoted one of `args`.
fn prints_all(args: &[Word]) -> bool {
    const OPTIONS: &[&str] = &[
        "-nonewline",
        "-noenumerate",
        "-foregroundcolor",
        "-backgroundcolor",
    ];
    args.iter()
        .filter(|arg| arg.quoted.is_none() && arg.text.starts_with('-'))
        .all(|arg| OPTIONS.contains(&arg.text.to_lowercase().as_str()))
}

/// What an argument of one of [`WRITERS`] is.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Target,
    Text,
    Setting,
}

/// Where `args` of the PowerShell command `name`, one of [`WRITERS`], have the text it writes.
/// `None` unless it surely writes one file, whose name is plain.
fn written_values(name: &str, args: &[Word]) -> Option<Vec<Range<usize>>> {
    let mut given = Vec::new();
    let mut unnamed = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg.quoted.is_some() || !arg.text.starts_with('-') {
            unnamed.push(arg);
            if arg.listed {
                unnamed.extend(list(&mut args)?);
            }
            continue;
        }
        let role = match arg.text.to_lowercase().as_str() {
            "-path" | "-literalpath" | "-filepath" => Role::Target,
            "-value" | "-inputobject" => Role::Text,
            "-encoding" | "-width" => Role::Setting,
            "-append" | "-force" | "-noclobber" | "-nonewline" | "-passthru" => continue,
            _ => return None,
        };
        let value = args.next()?;
        given.push((role, value));
        if value.listed {
            given.extend(list(&mut args)?.into_iter().map(|value| (role, value)));
        }
    }
    let places: &[Role] = match name {
        "set-content" | "add-content" => &[Role::Target, Role::Text],
        "out-file" => &[Role::Target, Role::Setting],
        _ => &[Role::Target],
    };
    let mut left = places
        .iter()
        .copied()
        .filter(|role| !given.iter().any(|(it, _)| it == role))
        .collect::<Vec<_>>()
        .into_iter();
    let mut more = None;
    for word in unnamed {
        let role = match more.take() {
            Some(role) => role,
            None => left.next()?,
        };
        more = word.listed.then_some(role);
        given.push((role, word));
    }
    let of = |role| given.iter().filter(move |(it, _)| *it == role);
    let one = of(Role::Target).count() == 1 && of(Role::Target).all(|(_, to)| placed(to, true));
    one.then(|| {
        of(Role::Text)
            .filter_map(|(_, it)| it.quoted.clone())
            .collect()
    })
}

/// The rest of a list whose first item a comma follows.
fn list<'a>(args: &mut std::slice::Iter<'a, Word>) -> Option<Vec<&'a Word>> {
    let mut found = Vec::new();
    loop {
        let item = args.next()?;
        found.push(item);
        if !item.listed {
            return Some(found);
        }
    }
}

/// Whether giving `variable`, in PowerShell, a value changes nothing that a command runs: not
/// `$env:PATH`, `$function:x` or `$PSDefaultParameterValues`.
fn assignable(variable: &Word) -> bool {
    let name = variable.text.to_lowercase();
    let Some(name) = name.strip_prefix('$').filter(|_| variable.quoted.is_none()) else {
        return false;
    };
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (plain && !name.starts_with("ps")) || ["env:temp", "env:tmp"].contains(&name)
}

/// Whether `word` surely names a place in the file system, or is an option: no variable but the
/// temp folder's, no wildcard, and none of PowerShell's other drives (`function:x`).
fn placed(word: &Word, powershell: bool) -> bool {
    let text = word.text.as_str();
    if powershell && text.eq_ignore_ascii_case("$null") {
        return true;
    }
    let (plain, path) = match in_temp(text, powershell) {
        Some(rest) => (!rest.contains(['$', '*', '?', '[', '`']), rest),
        None => (word.plain, text),
    };
    plain && !(powershell && path.match_indices(':').any(|(at, _)| at != 1))
}

/// Whether `word` names a `.git` folder, or a file `config` as a bare repository has at its top,
/// whose text names programs that git runs.
fn names_git_folder(word: &Word) -> bool {
    let names: Vec<String> = word
        .text
        .split(['/', '\\', ':', '='])
        .map(|name| name.trim_end_matches(['.', ' ']).to_lowercase())
        .collect();
    names.last().is_some_and(|name| name == "config")
        || names
            .iter()
            .any(|name| name == ".git" || name.starts_with("git~"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #4822: the text a command puts in a file or prints, in PowerShell (`true`) and in Bash.
    #[test]
    fn text_a_command_only_puts_in_a_file_or_prints_is_only_written() {
        for (powershell, command, texts) in [
            (true, "@'\na\n'@ | Set-Content x.js", &["a\n"][..]),
            (
                true,
                "@'\r\na\r\n'@ | Out-File -Append x.js\r\n",
                &["a\r\n"],
            ),
            (true, "@\"\n$a `$b\n\"@ > src\\x.js", &["$a `$b\n"]),
            (true, "'a', \"b\" | Tee-Object x | Out-Null", &["a", "b"]),
            (true, "Set-Content x 'it''s' -NoNewline", &["it''s"]),
            (
                true,
                "Add-Content -Value 'a', 'b' -Path 'my x' -Encoding utf8",
                &["a", "b"],
            ),
            (true, "mkdir y; echo 'a' >> $env:TEMP\\x 2>&1", &["a"]),
            (true, "Write-Host \"a\" -ForegroundColor Red # 'b", &["a"]),
            (true, "'a' > x\ngit --no-pager diff --stat", &["a"]),
            (
                true,
                "$null = New-Item -Force -Path 'C:\\t'; $env:TMP = 'C:\\t'; 'a' > x",
                &["a"],
            ),
            (false, "cat > x.js <<'EOF'\na\nEOF\n", &["a\n"]),
            (false, "cat <<-EOF | tee x y\n\ta $b\n\tEOF", &["\ta $b\n"]),
            (
                false,
                "cat <<A >x; cat >y <<\"B\"\na\nA\nb\nB",
                &["a\n", "b\n"],
            ),
            (false, "cat <<< 'a' > \"$TMPDIR/x\" && ls y", &["a"]),
            (false, "echo 'a' \"it's\" >> x 2>&1", &["a", "it's"]),
            (
                false,
                "printf '%s\\n' \"b\" | tee -a x; rg b src",
                &["%s\\n", "b"],
            ),
            (
                false,
                "mkdir -p '/t'; export TMP='/t' TEMP='/t'; echo 'a'",
                &["a"],
            ),
        ] {
            let found: Vec<&str> = only_written(command, powershell)
                .into_iter()
                .map(|span| &command[span])
                .collect();
            assert_eq!(found, texts, "{command}");
        }
    }

    /// #4822: text that a shell or an interpreter gets, or that the same command may run or read
    /// as a path later, and text a command may write elsewhere than it seems to.
    #[test]
    fn text_a_command_may_run_is_not_only_written() {
        for (powershell, command) in [
            (true, "@'\na\n'@ | python -"),
            (true, "'a' | iex"),
            (true, "'a' | Get-Content"),
            (true, "'a' | cd; ls"),
            (true, "'a' | Tee-Object x | node -"),
            (true, "'a' > x.ps1; .\\x.ps1"),
            (true, "'a' > x.js\nnode x.js"),
            (true, "'a' > x.js && npm test"),
            (true, "'a' > x.ps1; & ./x.ps1"),
            (true, "'a' > x; Get-Content x | iex"),
            (true, "$x = 'a'; $x | Set-Content y"),
            (true, "$x='a'; 'b' > y; $x"),
            (true, "$env:PATH = 'a'; 'b' > y"),
            (true, "$PSDefaultParameterValues = 'a'; 'b' > y"),
            (true, "\"$(cat a)\" > x"),
            (true, "@\"\n$(cat a)\n\"@ > x"),
            (true, "@'\na\n'@ -replace 'b' > x"),
            (true, "'a'.Length > x"),
            (true, "@'\na\n ’@\n’@ | iex\n'@ > x"),
            (true, "'a’ | iex; ‘b' > x"),
            (true, "@'\na\r'@ | iex\n'@ > x"),
            (true, "Set-Content function:ls 'a'; ls"),
            (true, "cd function:; Set-Content ls 'a'; ls"),
            (true, "Set-Content $x 'a'"),
            (true, "Set-Content x* 'a'"),
            (true, "Set-Content x -Stream 'a'"),
            (true, "Set-Content -Val 'a' x"),
            (true, "Write-Output -OutVariable 'a'"),
            (true, "sc x 'a'"),
            (true, "<# ' #> iex 'a' > x"),
            (true, "'a' > .git\\config; git status"),
            (true, "'a' > GIT~1\\x"),
            (true, "'a' > x; git commit -m b"),
            (true, "'a' > x; git grep -nOless b"),
            (false, "python3 - <<'EOF'\na\nEOF"),
            (false, "cat <<'EOF' | sh\na\nEOF"),
            (false, "cat > x.sh <<'EOF'\na\nEOF\nbash x.sh"),
            (false, "cat > x.sh <<'EOF' && . ./x.sh\na\nEOF"),
            (false, "cat <<EOF\n$(a)\nEOF"),
            (false, "cat <<EOF\n`a`\nEOF"),
            (false, "cat <<'EOF'\na\n EOF\nsh x\nEOF"),
            (false, "cat <<'EOF'\na"),
            (false, "cat <<'EOF'\na\r\nEOF"),
            (false, "echo 'a' | xargs cat"),
            (false, "echo 'a' | wc --files0-from=-"),
            (false, "echo 'a' > x & sh x"),
            (false, "echo \"`a`\""),
            (false, "echo $'a'"),
            (false, "echo 'a' > >(sh)"),
            (false, "printf -v PATH 'a'; ls"),
            (false, "export PATH='a'; ls"),
            (false, "X='a' ls"),
            (false, "ls() { sh; }; echo 'a' > x"),
            (false, "echo 'a' > $X"),
            (false, "echo 'a' > x; sed -i 1d x"),
            (false, "echo 'a' > x; rg --pre ./x b"),
            (false, "echo 'a' > bare/config; cd bare; git status"),
        ] {
            let found = only_written(command, powershell);
            assert!(found.is_empty(), "{command}: {found:?}");
        }
    }

    #[test]
    fn only_files_a_command_plainly_writes_are_its_targets() {
        for (command, files) in [
            ("echo x > .proofkin/.env", &[".proofkin/.env"][..]),
            ("echo x>>'a b' 2>&1", &["a b"]),
            ("make &> all.log 2> /dev/null", &["all.log", "/dev/null"]),
            ("cat .env | tee -a copy", &["copy"]),
            ("cat .env > out.txt", &["out.txt"]),
            ("cp .env out.txt; rm -f old", &["out.txt", "old"]),
            ("Set-Content -Path .env -Value 'x > y'", &[".env"]),
            ("'x' | Out-File .env", &[".env"]),
            ("Copy-Item .env -Destination new", &["new"]),
            (
                "cat > doc.md <<'EOF'\nrun x > .env\nEOF\ntouch b",
                &["doc.md", "b"],
            ),
            // Read, quoted, expanded or in a folder it can't tell.
            ("cat < .env", &[]),
            ("grep '> .env' notes # > .env", &[]),
            ("echo x > $FILE; echo x > *.env", &[]),
            ("cd $DIR && echo x > .env", &[]),
        ] {
            assert_eq!(targets(command), files, "{command}");
        }
        let nested = PathBuf::from("sub").join(".env");
        assert_eq!(
            targets("cd sub && echo x > .env"),
            [nested.to_string_lossy()]
        );
    }
}
