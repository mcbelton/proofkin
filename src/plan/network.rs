//! Finding where a step's text tells its task to run a command that needs the network (#2460):
//! a task's sandbox has no network, and the GitHub CLI can't sign in there.

/// The commands that need the network, as words: `gh` with one of [`GH_COMMANDS`], or one of
/// these.
const COMMANDS: [&[&str]; 9] = [
    &["curl"],
    &["wget"],
    &["invoke-webrequest"],
    &["invoke-restmethod"],
    &["git", "clone"],
    &["git", "fetch"],
    &["git", "pull"],
    &["git", "push"],
    &["git", "ls-remote"],
];

/// The GitHub CLI's commands, all of which reach GitHub.
const GH_COMMANDS: [&str; 16] = [
    "api", "auth", "browse", "cache", "gist", "issue", "label", "pr", "project", "release", "repo",
    "run", "search", "secret", "variable", "workflow",
];

/// Words that, before a command in a sentence, tell the task to run it.
const RUN_WORDS: [&str; 16] = [
    "run",
    "runs",
    "running",
    "execute",
    "executing",
    "call",
    "calling",
    "invoke",
    "invoking",
    "use",
    "using",
    "with",
    "via",
    "through",
    "type",
    "try",
];

/// Words that, anywhere in a sentence, say not to run what it names, or to do something else.
const NOT_WORDS: [&str; 10] = [
    "don't", "dont", "do-not", "never", "without", "instead", "rather", "avoid", "can't", "cannot",
];

/// The first command that needs the network that `text`, a step's own words, tells its task to
/// run, as it names it (`gh issue view`, `git fetch`): one a sentence starts with, or names after
/// a word that says to run it ("Run …", "with …", "using …"), unless the sentence says not to
/// ("don't", "never", "instead of"…). A sentence that only mentions one, or says to use what the
/// task is given instead, names none.
pub(super) fn network_instruction(text: &str) -> Option<String> {
    sentences(text).into_iter().find_map(|sentence| {
        let normalized = sentence
            .to_lowercase()
            .replace(['’', '‘'], "'")
            .replace("do not", "do-not");
        let words: Vec<&str> = normalized
            .split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '(' | ')' | ',' | ':'))
            .map(|w| {
                w.trim_matches(|c: char| matches!(c, '.' | '!' | '?' | '*' | '\'' | '[' | ']'))
            })
            .filter(|w| !w.is_empty())
            .collect();
        if words.iter().any(|w| NOT_WORDS.contains(w)) {
            return None;
        }
        (0..words.len()).find_map(|at| {
            let named = command_at(&words[at..])?;
            let told = at == 0 || words[..at].iter().any(|w| RUN_WORDS.contains(w));
            told.then_some(named)
        })
    })
}

/// The command `words` start with, if they start with one that needs the network, as it names it.
fn command_at(words: &[&str]) -> Option<String> {
    if words.first() == Some(&"gh") {
        let command = words.get(1).filter(|w| GH_COMMANDS.contains(*w))?;
        let sub = words
            .get(2)
            .filter(|w| w.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
        return Some(match sub {
            Some(sub) => format!("gh {command} {sub}"),
            None => format!("gh {command}"),
        });
    }
    COMMANDS
        .iter()
        .find(|command| words.starts_with(command))
        .map(|command| command.join(" "))
}

/// `text`'s sentences: split at its line ends, and at `.`, `!`, `?` and `;` before a space.
fn sentences(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let ends = chars.peek().is_none_or(|(_, next)| next.is_whitespace());
        if c == '\n' || (matches!(c, '.' | '!' | '?' | ';') && ends) {
            found.push(&text[start..at]);
            start = at + c.len_utf8();
        }
    }
    found.push(&text[start..]);
    found
}
