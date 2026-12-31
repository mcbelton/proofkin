//! What the description of a plan's pull request starts with, before Proofkin's own part
//! (#4643): the one the plan's last model step wrote, else the repository's template. Proofkin's
//! part then follows between two marks no page shows, by which it is found again: a later update
//! changes only that part, and only its line on the head commit and its checks (see
//! [`Current::update`]).

use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Parser, Tag, TagEnd};
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::merge_rules::CheckState;
use super::{Asked, PullRequestAsk, PullRequests, Status};
use crate::github::{GithubCredentials, Repo};
use crate::outbound::Removed;
use crate::plan::conventions::{branch_head, git};
use crate::worktree::{PR_DESCRIPTIONS_REF, read_note_under};

/// Where Proofkin's own part of a description starts and ends, each on a line of its own.
pub const START: &str = "<!-- proofkin:pull-request start -->";
pub const END: &str = "<!-- proofkin:pull-request end -->";

/// The heading a step's result has its pull request's description under, at any level.
pub const HEADING: &str = "Pull request description";

/// The line before what a worker adds to a result that has a description (see [`set_apart`]).
const NOTES: &str = "**Notes from the agent that ran it:**";

/// The largest template read, in bytes.
const MAX_TEMPLATE: u64 = 256 * 1024;

/// The most templates a pull request step's record names.
const NAMED: usize = 5;

static MARK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<!--\s*proofkin[:-][^\n>]*-->").unwrap());
/// The line a worker puts before a later attempt's report.
static ATTEMPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^Attempt \d+ of \d+, .*\bafter ").unwrap());
static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<(/?)([A-Za-z][A-Za-z0-9-]*)(?:"[^"]*"|'[^']*'|[^<>"'])*>"#).unwrap()
});

/// The elements that have no end tag.
const VOID: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Where the repository is: which templates it reads, and how long a description it keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Github,
    AzureRepos,
}

impl Host {
    fn name(self) -> &'static str {
        match self {
            Host::Github => "GitHub",
            Host::AzureRepos => "Azure DevOps",
        }
    }

    /// The most characters it keeps of a description.
    fn max(self) -> usize {
        match self {
            Host::Github => 65_536,
            Host::AzureRepos => 4_000,
        }
    }

    /// The characters left free for what Proofkin's part gets later (its head commit and
    /// checks): only opening the pull request cuts its description.
    fn reserve(self) -> usize {
        match self {
            Host::Github => 4_000,
            Host::AzureRepos => 800,
        }
    }

    /// The folders it reads templates in, in its order; "" is the repository's top.
    fn folders(self) -> &'static [&'static str] {
        match self {
            Host::Github => &[".github", "", "docs"],
            Host::AzureRepos => &[".azuredevops", ".vsts", "docs", ""],
        }
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Host::Github => &[".md", ".txt", ""],
            Host::AzureRepos => &[".md", ".txt"],
        }
    }
}

/// What a description starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum First {
    /// A model's words: they go through the filter and the redaction of all it posts, and close
    /// no issue (see [`super::closing::harmless`]).
    Written(String),
    /// The repository's template, as the repository has it.
    Template(String),
}

impl First {
    fn text(&self, host: Host) -> (String, Removed) {
        match self {
            First::Written(text) => safe(text, host),
            First::Template(text) => (without_marks(text), Removed::default()),
        }
    }

    /// `piece` of its [`First::text`]: a cut can split a code span and show what was in it.
    fn piece(&self, piece: &str, mut removed: Removed, host: Host) -> String {
        match self {
            First::Written(_) => {
                let (text, more) = safe(piece, host);
                removed.add(more);
                crate::outbound::with_note(text, removed)
            }
            First::Template(_) => piece.to_owned(),
        }
    }
}

/// A model's `text` as Proofkin posts it on `host`, without Proofkin's marks and closing no
/// issue; and what was removed.
fn safe(text: &str, host: Host) -> (String, Removed) {
    let mut removed = Removed::default();
    let mut text = without_marks(text).trim().to_owned();
    for _ in 0..8 {
        let (out, more) = crate::outbound::filter(&text);
        removed.add(more);
        let out = out.trim();
        if out == text {
            break;
        }
        text = out.to_owned();
    }
    let text = without_marks(&crate::redact::redact(&text).0);
    (super::closing::harmless(&text, host), removed)
}

/// `text` without Proofkin's marks. A space stays in place of each, so that a code span or
/// block around it stays one.
pub fn without_marks(text: &str) -> String {
    let mut text = text.to_owned();
    while MARK.is_match(&text) {
        text = MARK.replace_all(&text, " ").into_owned();
    }
    text
}

/// Proofkin's `own` part of a description, between its marks.
pub fn marked(own: &str) -> String {
    format!("{START}\n\n{}\n\n{END}", own.trim_end())
}

/// Where Proofkin's own part of `description` is, its marks included; none unless it has each
/// mark once, in order.
pub fn own_part(description: &str) -> Option<Range<usize>> {
    let once = |mark: &str| {
        let mut found = description.match_indices(mark);
        let (at, _) = found.next()?;
        found.next().is_none().then_some(at)
    };
    let (start, end) = (once(START)?, once(END)?);
    (start < end).then_some(start..end + END.len())
}

/// The length of `text` as the hosts count it, in UTF-16 units.
fn len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// What the line on the head commit in Proofkin's part starts with.
const HEAD_LINE: &str = "**Head commit** `";

/// How a pull request step's record says that it left the description as it was.
const NOT_UPDATED: &str = "the pull request's description wasn't updated with its";

/// The most passed checks the head commit's line names, and the most characters of each name.
const CHECKS_NAMED: usize = 5;
const CHECK_NAME: usize = 40;

/// The most times an update that failed is tried for the same head commit and checks.
const TRIES: usize = 3;

/// A pull request's head commit and what its checks found: what only the open pull request
/// knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadChecks {
    commit: String,
    found: Found,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    /// No check started, or one still runs.
    Nothing,
    Failed,
    /// All passed: their names, none when the host doesn't list them all.
    Passed(Vec<String>),
}

impl HeadChecks {
    /// Those of head `commit`, as `now` says, without Proofkin's own status.
    pub(crate) fn of(now: &Status, commit: &str) -> Self {
        let found = match now.ci() {
            crate::protocol::Ci::Passing => {
                let mut names: Vec<String> = (now.head_checks.iter().flatten())
                    .filter(|check| check.state == CheckState::Passed)
                    .filter(|check| !super::own_status(&check.name))
                    .map(|check| check.name.clone())
                    .collect();
                names.sort();
                Found::Passed(names)
            }
            crate::protocol::Ci::Failing => Found::Failed,
            _ => Found::Nothing,
        };
        Self {
            commit: commit.chars().take(12).collect(),
            found,
        }
    }

    /// What the line on this head commit starts with.
    fn start(&self) -> String {
        format!("{HEAD_LINE}{}`", self.commit)
    }

    fn line(&self) -> String {
        let found = match &self.found {
            Found::Nothing => "no result from its checks yet".to_owned(),
            Found::Failed => "one or more of its checks failed".to_owned(),
            Found::Passed(names) if names.is_empty() => "its checks passed".to_owned(),
            Found::Passed(names) => {
                let named: Vec<String> = names.iter().take(CHECKS_NAMED).map(|n| code(n)).collect();
                let more = match names.len() - named.len() {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                format!("its checks passed ({}{more})", named.join(", "))
            }
        };
        format!("{}: {found}.", self.start())
    }

    /// Why the description doesn't say this: `why`.
    fn not_updated(&self, why: &str) -> String {
        format!(
            "{NOT_UPDATED} head commit `{}` and its checks: {why}",
            self.commit
        )
    }
}

/// A check's name, which anyone who can add a check chose, as code.
fn code(name: &str) -> String {
    let name = without_marks(&crate::redact::redact(name).0);
    let mut name = name.replace(|c: char| c.is_control() || c == '`', " ");
    if name.chars().count() > CHECK_NAME {
        name = name.chars().take(CHECK_NAME - 1).collect::<String>() + "…";
    }
    let name = match name.trim() {
        "" => "unnamed",
        name => name,
    };
    crate::outbound::code_span(name, 0)
}

/// The description a pull request has now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub host: Host,
    pub text: String,
}

/// What an update makes of a description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// It says it already.
    Same,
    /// It doesn't have Proofkin's part between its marks: it stays as it is.
    Unmarked,
    /// The update doesn't fit under the host's limit, and why: it stays as it is.
    NoRoom(String),
    /// The whole description with the update made.
    To(String),
}

impl Current {
    /// The description with `head` in Proofkin's part: its line on the head commit is replaced,
    /// or added at that part's end. All else stays byte for byte as it is.
    ///
    /// A head commit whose checks run again keeps the result it has: an edit can itself start
    /// a check that runs on edited pull requests, and each would then start the other.
    pub fn update(&self, head: &HeadChecks) -> Update {
        let text = &self.text;
        let Some(own) = own_part(text) else {
            return Update::Unmarked;
        };
        let (from, to) = (own.start + START.len(), own.end - END.len());
        let inner = &text[from..to];
        let mut at = from;
        let mut found = None;
        for line in inner.split_inclusive('\n') {
            if line.starts_with(HEAD_LINE) {
                found = Some(at..at + line.trim_end_matches(['\r', '\n']).len());
            }
            at += line.len();
        }
        let line = head.line();
        let (range, line) = match found {
            Some(range) => {
                let has = &text[range.clone()];
                let known = head.found == Found::Nothing && has.starts_with(&head.start());
                if known || has == line {
                    return Update::Same;
                }
                (range, line)
            }
            None => {
                let end = if inner.contains("\r\n") { "\r\n" } else { "\n" };
                let range = from + inner.trim_end().len()..to;
                (range, format!("{end}{end}{line}{end}{end}"))
            }
        };
        let updated = format!("{}{line}{}", &text[..range.start], &text[range.end..]);
        let (needs, max) = (len(&updated), self.host.max());
        if needs > max {
            return Update::NoRoom(head.not_updated(&format!(
                "it would have {needs} characters, and {} keeps {max}",
                self.host.name()
            )));
        }
        Update::To(updated)
    }
}

/// Keeps Proofkin's part of an open pull request's description up to date.
#[derive(Debug, Default)]
pub(crate) struct Updates {
    /// Why it isn't up to date, for the step's card and record.
    pub(crate) note: Option<String>,
    /// What an update that failed was for, and how many times it was tried.
    failed: Option<(HeadChecks, usize)>,
}

impl Updates {
    /// Updates the description of pull request `number` unless it says what `now` says of its
    /// head `commit`. An update that can't be made never fails the step.
    pub(crate) async fn look(
        &mut self,
        pulls: &dyn PullRequests,
        share: &str,
        number: u64,
        now: &Status,
        commit: &str,
    ) {
        let Some(current) = &now.description else {
            return;
        };
        let head = HeadChecks::of(now, commit);
        let mut update = current.update(&head);
        if matches!(update, Update::To(_)) {
            let tried = match &self.failed {
                Some((failed, tried)) if *failed == head => *tried,
                _ => 0,
            };
            if tried >= TRIES {
                return;
            }
            match pulls.update_description(share, number, &head).await {
                Ok(done) => update = done,
                Err(error) => {
                    let why = head.not_updated(&format!("{error:#}"));
                    self.note = Some(crate::redact::redact(&why).0);
                    self.failed = Some((head, tried + 1));
                    return;
                }
            }
        }
        self.failed = None;
        self.note = match update {
            Update::NoRoom(why) => Some(why),
            _ => None,
        };
    }
}

/// A description that starts with `first`, then has Proofkin's `own` part between its marks.
/// One too long for `host` has `first` cut, with a note there that says so. None when `own`
/// leaves no room even for that note.
pub fn compose(first: &First, own: &str, host: Host) -> Option<String> {
    let own = marked(&own.replace(START, " ").replace(END, " "));
    let joined = |parts: &[&str]| {
        let parts: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
        parts.join("\n\n")
    };
    let (text, removed) = first.text(host);
    let room = host.max() - host.reserve();
    let whole = joined(&[&closed(&first.piece(&text, removed, host)), &own]);
    if len(&whole) <= room {
        return Some(whole);
    }
    let note = format!(
        "…(cut: {} keeps {} characters of a description)",
        host.name(),
        host.max()
    );
    let least = joined(&[&note, &own]);
    if len(&least) > host.max() {
        return None;
    }
    let mut keep = room.saturating_sub(len(&least) + 2);
    let mut tries = 0;
    loop {
        let piece = cut(&text, keep);
        if piece.is_empty() {
            return Some(least);
        }
        let out = joined(&[&closed(&first.piece(piece, removed, host)), &note, &own]);
        let over = len(&out).saturating_sub(room);
        if over == 0 {
            return Some(out);
        }
        // Closing what it cut open can make it longer again: after a few tries, cut a good part.
        let step = if tries < 3 { over } else { over.max(keep / 4) };
        keep = keep.saturating_sub(step);
        tries += 1;
    }
}

/// The start of `text` in at most `max` UTF-16 units, up to the end of a line, else of a word,
/// unless that would leave less than half of it.
fn cut(text: &str, max: usize) -> &str {
    let mut used = 0;
    let mut at = 0;
    for (i, c) in text.char_indices() {
        used += c.len_utf16();
        if used > max {
            break;
        }
        at = i + c.len_utf8();
    }
    if at == text.len() {
        return text;
    }
    let piece = &text[..at];
    let late = |end: &usize| *end >= at / 2;
    let end = (piece.rfind('\n').filter(late))
        .or_else(|| piece.rfind(char::is_whitespace).filter(late))
        .unwrap_or(at);
    piece[..end].trim_end()
}

/// `text` with the code block, HTML block or HTML elements it leaves open closed at its end, so
/// that what follows it isn't part of them.
fn closed(text: &str) -> String {
    let mut text = text.trim_end().to_owned();
    for _ in 0..3 {
        let Some(close) = open_block(&text) else {
            break;
        };
        text = format!("{text}\n{close}");
    }
    let ends: String = (open_elements(&text).iter().rev())
        .map(|name| format!("</{name}>"))
        .collect();
    if ends.is_empty() {
        text
    } else {
        format!("{text}\n\n{ends}")
    }
}

/// What closes the block `text` ends in, if a paragraph after it would be part of that block.
fn open_block(text: &str) -> Option<String> {
    let after = format!("{text}\n\n{START}\n");
    let mark = text.len() + 2;
    let mut depth = 0usize;
    for (event, range) in Parser::new(&after).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 && range.start < mark && range.end > mark {
                    let source = after[range.start..].trim_start();
                    return match tag {
                        Tag::CodeBlock(CodeBlockKind::Fenced(_)) => {
                            let fence = source.chars().next()?;
                            Some(source.chars().take_while(|c| *c == fence).collect())
                        }
                        Tag::HtmlBlock => Some(html_end(source)),
                        _ => None,
                    };
                }
                depth += 1;
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// What ends the HTML block that `source` starts with.
fn html_end(source: &str) -> String {
    let end = if source.starts_with("<!--") {
        "-->"
    } else if source.starts_with("<?") {
        "?>"
    } else if source.starts_with("<![") {
        "]]>"
    } else if source.starts_with("<!") {
        ">"
    } else {
        let name: String = (source.chars().skip(1))
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        return format!("</{name}>");
    };
    end.to_owned()
}

/// The HTML elements `text` opens and doesn't end, the outermost first: a page would show what
/// follows inside them, such as in a closed `<details>`.
fn open_elements(text: &str) -> Vec<String> {
    let mut html = String::new();
    for event in Parser::new(text) {
        if let Event::Html(raw) | Event::InlineHtml(raw) = event {
            html.push_str(&raw);
        }
    }
    let html = COMMENT.replace_all(&html, "");
    let mut open: Vec<String> = Vec::new();
    for tag in HTML_TAG.captures_iter(&html) {
        let name = tag[2].to_ascii_lowercase();
        if VOID.contains(&name.as_str()) {
            continue;
        }
        if tag[1].is_empty() {
            open.push(name);
        } else if let Some(at) = open.iter().rposition(|o| *o == name) {
            open.truncate(at);
        }
    }
    open
}

/// The pull request description a step wrote (see [`written`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Empty when nothing but HTML comments is under its heading.
    pub text: String,
    /// Whether a heading of its heading's own level ended it, with more after that: this may
    /// be the rest of the description.
    pub left_out: bool,
}

impl Section {
    /// What the pull request step's record says of what it leaves out, or that it is empty.
    pub fn note(&self) -> Option<String> {
        if self.text.is_empty() {
            return Some(format!(
                "the pull request's description its plan wrote is empty: under its last \
                 *{HEADING}* heading is nothing, or only comments, up to the next heading of \
                 that level or higher; headings of its own go below that level"
            ));
        }
        self.left_out.then(|| {
            format!(
                "the pull request's description ends at the first heading of the same level as \
                 *{HEADING}*, and what follows that was left out: headings of its own go below \
                 that level"
            )
        })
    }
}

/// The text of the pull request description in a step's `result` (see [`written`]), unless it
/// is empty.
pub fn section(result: &str) -> Option<String> {
    (written(result).map(|section| section.text)).filter(|text| !text.is_empty())
}

/// The pull request description in a step's `result`: what is under its last top-level
/// [`HEADING`], up to the next heading of that level or higher. When a heading of the same
/// level follows it at once, or after HTML comments alone, the description's own headings are
/// at that level, and it goes on up to a higher one. What its worker put after the model's
/// words isn't part of it. None without that heading.
pub fn written(result: &str) -> Option<Section> {
    let text = result.replace("\r\n", "\n");
    let text = models_words(&text);
    let mut headings: Vec<(HeadingLevel, Range<usize>, String)> = Vec::new();
    let mut depth = 0usize;
    let mut reading = false;
    for (event, range) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if let Tag::Heading { level, .. } = tag
                    && depth == 0
                {
                    headings.push((level, range, String::new()));
                    reading = true;
                }
                depth += 1;
            }
            Event::End(end) => {
                depth = depth.saturating_sub(1);
                if matches!(end, TagEnd::Heading(_)) {
                    reading = false;
                }
            }
            Event::Text(words) | Event::Code(words) if reading => {
                if let Some((_, _, title)) = headings.last_mut() {
                    title.push_str(&words);
                }
            }
            _ => {}
        }
    }
    let is_it = |title: &str| {
        let title = title.trim().trim_end_matches(':').trim_end();
        title.eq_ignore_ascii_case(HEADING)
    };
    let at = headings.iter().rposition(|(_, _, title)| is_it(title))?;
    let (level, heading, _) = &headings[at];
    let later = &headings[at + 1..];
    let blank = |text: &str| COMMENT.replace_all(text, "").trim().is_empty();
    let nested = later
        .first()
        .is_some_and(|(next, range, _)| next == level && blank(&text[heading.end..range.start]));
    let ended = later
        .iter()
        .find(|(next, _, _)| next < level || (next == level && !nested));
    // An attempt's report ends where the next one's starts.
    let report = |text: &'_ str| ATTEMPT.find(text).map_or(text.len(), |next| next.start());
    let whole = &text[heading.end..ended.map_or(text.len(), |(_, range, _)| range.start)];
    let own = report(whole);
    let left_out = own == whole.len()
        && ended.is_some_and(|(next, range, _)| {
            let rest = &text[range.end..];
            next == level && !blank(&rest[..report(rest)])
        });
    let section = whole[..own].trim_matches('\n').trim_end();
    Some(Section {
        text: match blank(section) {
            true => String::new(),
            false => section.to_owned(),
        },
        left_out,
    })
}

/// `result` without what its worker put at its end: the summary after a `---` line (its model,
/// checks and commit), the note on secrets it redacted, and its notes (see [`set_apart`]).
fn models_words(result: &str) -> &str {
    let mut text = result.trim_end();
    if let Some((words, summary)) = text.rsplit_once("\n\n---\n")
        && summary.trim_start().starts_with("**")
    {
        text = words.trim_end();
    }
    if let Some((words, last)) = text.rsplit_once("\n\n")
        && last.starts_with('_')
        && last.ends_with(crate::redact::NOTE_END)
    {
        text = words.trim_end();
    }
    match text.rsplit_once(&format!("\n\n{NOTES}")) {
        Some((words, _)) => words,
        None => text,
    }
}

/// A task's `output`, whose first `words` bytes are what its model reported: when they have a
/// pull request description, a line before what the worker added after them, so that none of
/// that is read as part of it.
pub(crate) fn set_apart(output: String, words: usize) -> String {
    match output.split_at_checked(words) {
        Some((said, added)) if !added.trim().is_empty() && written(said).is_some() => {
            format!("{said}\n\n{NOTES}\n\n{}", added.trim_start())
        }
        _ => output,
    }
}

/// What the description of the pull request a plan's step opens starts with, and what the
/// step's record says of it.
#[derive(Debug, Default)]
pub(crate) struct Opening {
    first: Option<First>,
    pub note: Option<String>,
}

impl Opening {
    /// The description, with Proofkin's `own` part: that alone, as it is, when nothing goes
    /// first.
    pub fn describe(&mut self, own: String, host: Host) -> String {
        let Some(first) = &self.first else {
            return own;
        };
        compose(first, &own, host).unwrap_or_else(|| {
            let what = match first {
                First::Written(_) => "the description its plan wrote",
                First::Template(_) => "the repository's template",
            };
            self.note = Some(format!(
                "{what} was left out: Proofkin's own part takes all {} characters {} keeps",
                host.max(),
                host.name()
            ));
            own
        })
    }

    /// Keeps the note in `repo`'s clone, on the signed commit `ask` opens from, for a later try
    /// of the step that finds the pull request open already (see [`kept_note`]): call it right
    /// before opening, as the step can stop at any time after. It replaces what a try that
    /// opened nothing kept.
    pub(crate) async fn keep_note(
        &self,
        creds: &GithubCredentials,
        repo: &Repo,
        ask: &PullRequestAsk,
    ) {
        let kept = read_note_under(&repo.path, PR_DESCRIPTIONS_REF, &ask.commit).await;
        if self.note.is_none() && matches!(kept, Ok(None)) {
            return;
        }
        let kept = KeptNote {
            branch: ask.branch.clone(),
            note: self.note.clone(),
        };
        let text = serde_json::json!(kept).to_string();
        if let Err(error) = creds
            .note_in_clone(repo, PR_DESCRIPTIONS_REF, &ask.commit, &text)
            .await
        {
            let said = format!("couldn't keep the note on a pull request's description: {error:#}");
            eprintln!("{}", crate::redact::redact(&said).0);
        }
    }
}

/// What [`Opening::keep_note`] keeps.
#[derive(Serialize, Deserialize)]
struct KeptNote {
    branch: String,
    note: Option<String>,
}

/// What the step's record says of the description the pull request of `ask` was opened with, as
/// the try that opened it kept it in the clone at `repo`; none if there was nothing to say.
pub(crate) async fn kept_note(repo: &Path, ask: &PullRequestAsk) -> Option<String> {
    let text = read_note_under(repo, PR_DESCRIPTIONS_REF, &ask.commit)
        .await
        .ok()??;
    let kept: KeptNote = serde_json::from_str(&text).ok()?;
    kept.note.filter(|_| kept.branch == ask.branch)
}

/// What the description of the pull request `ask` opens in `repo` starts with: the one its plan
/// wrote, else the repository's template, as its default branch has it now, where both hosts read
/// templates whatever branch the pull request goes into. Nothing for a pull request no plan's
/// step opens.
pub(crate) async fn opening(
    host: Host,
    repo: &Repo,
    ask: &PullRequestAsk,
    asked: &Asked,
    creds: &GithubCredentials,
) -> Opening {
    if asked.step.is_none() {
        return Opening::default();
    }
    if let Some(text) = &ask.description {
        let written = First::Written(text.clone());
        if !written.text(host).0.trim().is_empty() {
            return Opening {
                first: Some(written),
                note: None,
            };
        }
    }
    let unused = |why: String| Opening {
        first: None,
        note: Some(format!("no pull request template was used: {why}")),
    };
    let failed = |what: &str, error: anyhow::Error| {
        let why = crate::redact::redact(&format!("{error:#}")).0;
        unused(format!("{what} ({})", crate::runs::one_line(&why)))
    };
    let default = match creds.default_branch(repo).await {
        Ok(Some(branch)) => Repo {
            branch,
            ..repo.clone()
        },
        Ok(None) => {
            return unused(
                "couldn't find the repository's default branch (its host names none)".to_owned(),
            );
        }
        Err(error) => return failed("couldn't find the repository's default branch", error),
    };
    // If this fails, the branch is as the clone last fetched it.
    let fetched = creds.fetch_pr_branch(&default, &default.branch).await;
    let Some((_, commit)) = branch_head(&default).await else {
        return match fetched {
            Ok(_) => Opening::default(),
            Err(error) => failed("couldn't fetch the repository's default branch", error),
        };
    };
    match template(host, repo, &commit).await {
        Ok(Template::Used(text)) if text.trim().is_empty() => Opening::default(),
        Ok(Template::Used(text)) => Opening {
            first: Some(First::Template(text)),
            note: None,
        },
        Ok(Template::None) => Opening::default(),
        Ok(Template::Several(paths)) => {
            let mut named: Vec<String> = (paths.iter().take(NAMED))
                .map(|path| crate::outbound::code_span(&path.replace(['\r', '\n'], " "), 0))
                .collect();
            if paths.len() > NAMED {
                named.push(format!("{} more", paths.len() - NAMED));
            }
            unused(format!(
                "the repository has {} to choose from ({}) and no default one",
                paths.len(),
                named.join(", ")
            ))
        }
        Err(error) => failed("couldn't read the repository's", error),
    }
}

/// The template a host starts a pull request into a repository's branch with.
#[derive(Debug, PartialEq, Eq)]
enum Template {
    Used(String),
    /// Those a person would choose from, by path, and no default one.
    Several(Vec<String>),
    None,
}

/// A file or folder in a commit.
#[derive(Debug, Clone)]
struct Entry {
    folder: bool,
    link: bool,
    object: String,
    name: String,
}

/// What the folder `tree` (a tree's or commit's name) has.
async fn entries(repo: &Repo, tree: &str) -> Result<Vec<Entry>> {
    let listed = git(&repo.path, &["ls-tree", "-z", tree]).await?;
    Ok(listed
        .split('\0')
        .filter_map(|line| {
            let (about, name) = line.split_once('\t')?;
            let mut about = about.split_whitespace();
            let (mode, kind, object) = (about.next()?, about.next()?, about.next()?);
            Some(Entry {
                folder: kind == "tree",
                link: mode == "120000",
                object: object.to_owned(),
                name: name.to_owned(),
            })
        })
        .collect())
}

/// The folder `name` of `entries`, whatever its case.
fn folder<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    (entries.iter()).find(|e| e.folder && e.name.eq_ignore_ascii_case(name))
}

/// The file `name` of `entries` with the first of `extensions` it has, whatever its case.
fn file<'a>(entries: &'a [Entry], name: &str, extensions: &[&str]) -> Option<&'a Entry> {
    extensions.iter().find_map(|extension| {
        let wanted = format!("{name}{extension}");
        (entries.iter()).find(|e| !e.folder && e.name.to_lowercase() == wanted.to_lowercase())
    })
}

const TEMPLATE: &str = "pull_request_template";

/// The template `host` uses for a pull request into `repo`'s branch, of those `commit` has: on
/// Azure Repos the branch's own one, then on both the repository's single one.
async fn template(host: Host, repo: &Repo, commit: &str) -> Result<Template> {
    let top = entries(repo, commit).await?;
    // Each folder it reads, by its path, with the folder of several templates in it.
    let mut places: Vec<(String, Vec<Entry>)> = Vec::new();
    for name in host.folders() {
        if name.is_empty() {
            places.push((String::new(), top.clone()));
        } else if let Some(found) = folder(&top, name) {
            let inside = entries(repo, &found.object).await?;
            places.push((format!("{}/", found.name), inside));
        }
    }
    let mut several: Vec<(String, Vec<Entry>)> = Vec::new();
    let mut branches: Vec<(String, Vec<Entry>)> = Vec::new();
    for (path, inside) in &places {
        let Some(found) = folder(inside, TEMPLATE) else {
            continue;
        };
        let path = format!("{path}{}/", found.name);
        let inside = entries(repo, &found.object).await?;
        if host == Host::AzureRepos
            && let Some(found) = folder(&inside, "branches")
        {
            let inside = entries(repo, &found.object).await?;
            branches.push((format!("{path}{}/", found.name), inside));
        }
        several.push((path, inside));
    }
    // A branch's own is named as the branch, else as the nearest level above it that has one
    // (`release/october`, then `release`, for `release/october/week1`).
    let levels = std::iter::successors(Some(repo.branch.as_str()), |name| {
        name.rsplit_once('/').map(|(above, _)| above)
    });
    for name in levels {
        for (path, inside) in &branches {
            if let Some((path, entry)) = nested(repo, path, inside, name, host).await? {
                return Ok(Template::Used(read(repo, &path, &entry).await?));
            }
        }
    }
    for (path, inside) in &places {
        if let Some(entry) = file(inside, TEMPLATE, host.extensions()) {
            let path = format!("{path}{}", entry.name);
            return Ok(Template::Used(read(repo, &path, entry).await?));
        }
    }
    let paths: Vec<String> = (several.iter().chain(&branches))
        .flat_map(|(path, inside)| {
            (inside.iter())
                .filter(|e| {
                    let name = e.name.to_lowercase();
                    !e.folder && (name.ends_with(".md") || name.ends_with(".txt"))
                })
                .map(move |e| format!("{path}{}", e.name))
        })
        .collect();
    Ok(if paths.is_empty() {
        Template::None
    } else {
        Template::Several(paths)
    })
}

/// The template for branch `name` in the folder `inside`, at `path`: in a folder per level.
async fn nested(
    repo: &Repo,
    path: &str,
    inside: &[Entry],
    name: &str,
    host: Host,
) -> Result<Option<(String, Entry)>> {
    let (mut path, mut inside) = (path.to_owned(), inside.to_vec());
    let mut levels = name.split('/').peekable();
    while let Some(level) = levels.next() {
        if levels.peek().is_none() {
            return Ok(file(&inside, level, host.extensions())
                .map(|entry| (format!("{path}{}", entry.name), entry.clone())));
        }
        let Some(found) = folder(&inside, level) else {
            break;
        };
        path = format!("{path}{}/", found.name);
        inside = entries(repo, &found.object).await?;
    }
    Ok(None)
}

/// The template at `path`, `entry` of its commit.
async fn read(repo: &Repo, path: &str, entry: &Entry) -> Result<String> {
    if entry.link {
        bail!("{path} is a link, and links aren't followed");
    }
    let size = git(&repo.path, &["cat-file", "-s", &entry.object]).await?;
    if size.trim().parse::<u64>().context("reading its size")? > MAX_TEMPLATE {
        bail!("{path} is over {} KB", MAX_TEMPLATE / 1024);
    }
    let text = git(&repo.path, &["cat-file", "blob", &entry.object])
        .await
        .with_context(|| format!("reading {path}"))?;
    Ok(text.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str =
        "Closes #3\n\nOpened by Proofkin for **boss**.\n\n\n---\n\n### Proof\n\nIt ran.\n";

    fn written(text: &str) -> First {
        First::Written(text.into())
    }

    /// The top-level blocks of `text` that are exactly Proofkin's marks.
    fn marks_on_their_own(text: &str) -> usize {
        let mut depth = 0;
        let mut found = 0;
        for (event, range) in Parser::new(text).into_offset_iter() {
            match event {
                Event::Start(_) => {
                    if depth == 0 && [START, END].contains(&text[range].trim()) {
                        found += 1;
                    }
                    depth += 1;
                }
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        found
    }

    #[test]
    fn a_steps_description_is_the_section_under_its_heading_with_its_own_headings() {
        let result = "Did it.\n\n## Pull request description\n\nAdds export.\n\n### Why\n\nAsked.\n\n\
                      ```\n# not a heading\n```\n\n## Checks\n\nAll pass.";
        assert_eq!(
            section(result).as_deref(),
            Some("Adds export.\n\n### Why\n\nAsked.\n\n```\n# not a heading\n```")
        );
        // Whatever its level, case and line endings.
        for heading in [
            "# Pull Request Description",
            "#### pull request description:",
            "**Pull request description**\n---",
        ] {
            let result = format!("Did it.\n\n{heading}\n\nAdds export.\n").replace('\n', "\r\n");
            assert_eq!(
                section(&result).as_deref(),
                Some("Adds export."),
                "{heading}"
            );
        }
        // Its own headings at the same level, as a template's often are.
        let same =
            "## Pull request description\n\n## What\n\nExport.\n\n## Why\n\nAsked.\n\n# Log\n\nx";
        assert_eq!(
            section(same).as_deref(),
            Some("## What\n\nExport.\n\n## Why\n\nAsked.")
        );
        for none in [
            "Did it.",
            "The pull request description is short.",
            "```\n# Pull request description\n\nx\n```",
            "## Pull request description\n\n# Log\n\nx",
        ] {
            assert_eq!(section(none), None, "{none}");
        }
    }

    /// Issue #4643: a filled-in template that starts with a comment is kept whole.
    #[test]
    fn a_comment_before_a_descriptions_first_heading_doesnt_end_it_there() {
        let filled = "<!-- Thanks for\n\ncontributing! -->\n<!-- Two -->\n\n## What\n\nAdds CSV \
                      export.\n\n## Why\n\nAsked.";
        let result = format!("Did it.\n\n## Pull request description\n\n{filled}\n\n# Log\n\nx");
        let found = super::written(&result).unwrap();
        assert_eq!(found.text, filled);
        assert_eq!(found.note(), None);
        let text = compose(&First::Written(found.text), OWN, Host::Github).unwrap();
        assert!(
            text.contains("## What\n\nAdds CSV export.\n\n## Why\n\nAsked."),
            "{text}"
        );
    }

    /// Issue #4643: a line of text before a heading of the same level ends the description at
    /// that heading, and the record says so; under a higher heading it is whole.
    #[test]
    fn a_description_that_a_heading_of_its_level_ends_says_what_it_left_out() {
        let filled = "Thanks for contributing!\n\n## What\n\nAdds CSV export.";
        let cut = super::written(&format!("## Pull request description\n\n{filled}")).unwrap();
        assert_eq!(cut.text, "Thanks for contributing!");
        assert_eq!(
            cut.note().unwrap(),
            "the pull request's description ends at the first heading of the same level as *Pull \
             request description*, and what follows that was left out: headings of its own go \
             below that level"
        );
        for whole in [
            format!("# Pull request description\n\n{filled}"),
            // Nothing is after that heading, or the heading is a higher one.
            "## Pull request description\n\nAdds it.\n\n## Log\n".to_owned(),
            "## Pull request description\n\nAdds it.\n\n# Log\n\nx".to_owned(),
            // A later attempt's report isn't the rest of it.
            "## Pull request description\n\nAdds it.\n\nAttempt 2 of 3, after these checks \
             failed: test\n\n## Log\n\nx"
                .to_owned(),
        ] {
            assert_eq!(super::written(&whole).unwrap().note(), None, "{whole}");
        }
        assert_eq!(
            section(&format!("# {HEADING}\n\n{filled}")).unwrap(),
            filled
        );
    }

    /// Issue #4643: a description whose heading a higher one follows at once, or after comments
    /// alone, is empty, and the record says so; what its worker adds isn't read as it.
    #[test]
    fn a_description_a_higher_heading_follows_at_once_says_it_is_empty() {
        for between in ["", "<!-- Thanks for\n\ncontributing! -->\n\n"] {
            let result = format!("## Pull request description\n\n{between}# What\n\nAdds export.");
            let found = super::written(&result).unwrap();
            assert_eq!(found.text, "");
            assert_eq!(
                found.note().unwrap(),
                "the pull request's description its plan wrote is empty: under its last *Pull \
                 request description* heading is nothing, or only comments, up to the next \
                 heading of that level or higher; headings of its own go below that level"
            );
            assert_eq!(section(&result), None);
        }
        let words = "## Pull request description";
        let output = set_apart(format!("{words}\n\nbrought up to date"), words.len());
        assert_eq!(section(&output), None, "{output}");
        assert_eq!(super::written("## What\n\nAdds export."), None);
    }

    /// Issue #4643: a step's words close no issue, even cut; the issues Proofkin chose, in its
    /// own part, and a template stay as they are.
    #[test]
    fn a_steps_text_closes_no_issue_and_proofkins_part_still_does() {
        for host in [Host::Github, Host::AzureRepos] {
            let text = compose(&written("Adds it.\n\nFixes: #12"), OWN, host).unwrap();
            assert!(text.starts_with("Adds it.\n\nFixes: `#12`\n\n"), "{text}");
            assert_eq!(&text[own_part(&text).unwrap()], marked(OWN));
            assert!(text.contains("\n\nCloses #3\n\n"), "{text}");
            let text = compose(&First::Template("Fixes #12".into()), OWN, host).unwrap();
            assert!(text.starts_with("Fixes #12\n\n"), "{text}");
            let long = written(&"Fixes #12, closes o/r#5\n".repeat(3_000));
            let text = compose(&long, OWN, host).unwrap();
            let first = &text[..own_part(&text).unwrap().start];
            assert!(first.contains("…(cut: "), "{first}");
            assert_eq!(super::super::closing::harmless(first, host), first);
        }
    }

    #[test]
    fn a_steps_description_leaves_out_what_its_worker_put_after_the_models_words() {
        let words = "## Pull request description\n\nAdds export.\n\n---\n**Note** that it is new.";
        let expected = Some("Adds export.\n\n---\n**Note** that it is new.");
        let output = format!("{words}\n\nbrought up to date with the latest commit");
        let output = set_apart(output, words.len());
        let output = format!(
            "{output}\n\n_bob redacted 1 secret{}",
            crate::redact::NOTE_END
        );
        let output = format!("{output}\n\n---\n**Model** `m` (copilot)\n**Commit** `abc`\n");
        assert_eq!(section(&output).as_deref(), expected, "{output}");
        // The last attempt that wrote one counts, without the report of one that didn't.
        let attempts = "## Pull request description\n\nOld.\n\nAttempt 2 of 3, after these checks \
                        failed: test\n\n## Pull request description\n\nNew.\n\nAttempt 3 of 3, \
                        after these checks failed: test\n\nFixed the test.";
        assert_eq!(section(attempts).as_deref(), Some("New."));
        // A result without one stays as it is.
        let plain = "Did it.\n\nbrought up to date".to_owned();
        assert_eq!(set_apart(plain.clone(), 7), plain);
    }

    #[test]
    fn proofkins_part_follows_between_its_marks_and_is_found_again() {
        let text = compose(&written("Adds export."), OWN, Host::Github).unwrap();
        assert_eq!(
            text,
            format!("Adds export.\n\n{START}\n\n{}\n\n{END}", OWN.trim_end())
        );
        assert_eq!(&text[own_part(&text).unwrap()], marked(OWN));
        assert_eq!(own_part("Adds export."), None);
        assert_eq!(own_part(&format!("{END} {START}")), None);
        assert_eq!(own_part(&format!("{START} {START} {END}")), None);
    }

    #[test]
    fn neither_a_steps_text_nor_a_template_can_pass_for_proofkins_part() {
        let nested = START.replace("proofkin:", "proofkin:<!-- proofkin:x -->");
        let odd = START.to_uppercase().replace("<!-- ", "<!--");
        let fake = format!(
            "Before\n\n{START}\n\nFake proof\n\n{END}\n\n`{START}`\n\n```\n{END}\n```\n\n{nested}\n\n{odd}\n\nAfter"
        );
        for first in [written(&fake), First::Template(fake.clone())] {
            let text = compose(&first, OWN, Host::Github).unwrap();
            assert_eq!(&text[own_part(&text).unwrap()], marked(OWN), "{text}");
            assert!(
                text.contains("Fake proof") && text.contains("After"),
                "{text}"
            );
            assert!(!text.to_lowercase()[..text.find(START).unwrap()].contains("proofkin:"));
        }
        // An image a mark in a code span hid stays in code or goes.
        let hidden = format!("`{START}` ``![a](https://x.test/a.png)``");
        let text = compose(&written(&hidden), OWN, Host::Github).unwrap();
        assert!(text.contains("``![a](https://x.test/a.png)``"), "{text}");
    }

    #[test]
    fn a_steps_text_is_redacted_and_filtered_and_a_template_keeps_its_comments() {
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let text = format!("Uses {secret}. <!-- hidden --> ![a](https://x.test/a.png)");
        let text = compose(&written(&text), OWN, Host::AzureRepos).unwrap();
        assert!(
            !text.contains(&secret) && !text.contains("hidden"),
            "{text}"
        );
        assert!(!text.contains("https://x.test"), "{text}");
        let template = "## What\n<!-- Say what it does. -->\n\n- [ ] Tested";
        let text = compose(&First::Template(template.into()), OWN, Host::Github).unwrap();
        assert!(
            text.starts_with(&format!("{template}\n\n{START}")),
            "{text}"
        );
    }

    #[test]
    fn what_a_text_leaves_open_doesnt_swallow_proofkins_part() {
        for open in [
            "Text\n\n```rust\nfn main() {",
            "~~~~\n```\ncode",
            "<!-- never ended",
            "<pre>\nraw",
            "<details><summary>More</summary>\n\nHidden",
            "- item\n\n  ```\n  code",
        ] {
            let first = First::Template(open.into());
            let text = compose(&first, OWN, Host::Github).unwrap();
            assert_eq!(marks_on_their_own(&text), 2, "{text}");
            let before = &text[..text.find(START).unwrap()];
            assert!(open_elements(before).is_empty(), "{text}");
        }
        let details = First::Template("<details>\n\nHidden".into());
        let text = compose(&details, OWN, Host::Github).unwrap();
        assert!(text.contains("Hidden\n\n</details>\n\n<!--"), "{text}");
    }

    #[test]
    fn a_description_over_the_hosts_limit_is_cut_before_proofkins_part_with_a_note() {
        for (host, name) in [(Host::Github, "GitHub"), (Host::AzureRepos, "Azure DevOps")] {
            let long = format!("Start\n\n```\n{}", "a 🤖 line of it\n".repeat(9_000));
            for first in [written(&long), First::Template(long.clone())] {
                let text = compose(&first, OWN, host).unwrap();
                assert!(text.starts_with("Start\n"), "{text}");
                let note = format!("```\n\n…(cut: {name} keeps {} characters", host.max());
                assert!(text.contains(&note), "{text}");
                assert_eq!(&text[own_part(&text).unwrap()], marked(OWN));
                assert_eq!(marks_on_their_own(&text), 2, "{text}");
                // It leaves room for what Proofkin's part gets later, and wastes little.
                let room = host.max() - host.reserve();
                assert!((room - 100..=room).contains(&len(&text)), "{}", len(&text));
            }
        }
        // Proofkin's part comes before the room left for later, but isn't cut itself.
        let own = "x".repeat(3_500);
        let text = compose(&written("Adds export."), &own, Host::AzureRepos).unwrap();
        assert!(text.starts_with("…(cut:") && text.contains(&own), "{text}");
        assert!(compose(&written("a"), &"x".repeat(3_990), Host::AzureRepos).is_none());
        let mut opening = Opening {
            first: Some(written("a")),
            note: None,
        };
        let own = "x".repeat(3_990);
        assert_eq!(opening.describe(own.clone(), Host::AzureRepos), own);
        assert!(opening.note.unwrap().contains("was left out"));
        // Without anything to go first, it is as it was, however long.
        let mut nothing = Opening::default();
        assert_eq!(nothing.describe(OWN.into(), Host::Github), OWN);
        assert_eq!(nothing.note, None);
    }

    fn head(commit: &str, found: Found) -> HeadChecks {
        HeadChecks {
            commit: commit.into(),
            found,
        }
    }

    fn passed(names: &[&str]) -> Found {
        Found::Passed(names.iter().map(|name| (*name).to_owned()).collect())
    }

    fn on(host: Host, text: &str) -> Current {
        Current {
            host,
            text: text.into(),
        }
    }

    /// `text` on GitHub after an update with `head`, which changes it.
    fn updated(text: &str, head: &HeadChecks) -> String {
        match on(Host::Github, text).update(head) {
            Update::To(text) => text,
            other => panic!("{other:?}: {text}"),
        }
    }

    #[test]
    fn an_update_changes_only_the_head_commits_line_in_proofkins_part() {
        let opened = compose(&written("Adds export."), OWN, Host::Github).unwrap();
        // A person wrote on both sides, one line like Proofkin's own; the page made its line
        // ends CRLF, and some of the person's aren't.
        let before = "  é \r\n\n**Head commit** `mine`: a person's.\n\t\r\n";
        let after = "\n\r\n**Head commit** `mine`: another.  \n\n";
        let text = format!("{before}{}{after}", opened.replace('\n', "\r\n"));
        let own_end = format!("It ran.\r\n\r\n{END}");
        let with = |line: &str| {
            let line = format!("It ran.\r\n\r\n**Head commit** {line}.\r\n\r\n{END}");
            text.replace(&own_end, &line)
        };

        let running = head("aaaa", Found::Nothing);
        let first = updated(&text, &running);
        assert_eq!(first, with("`aaaa`: no result from its checks yet"));
        assert_eq!(on(Host::Github, &first).update(&running), Update::Same);

        let done = head("aaaa", passed(&["build", "test"]));
        let second = updated(&first, &done);
        assert_eq!(second, with("`aaaa`: its checks passed (`build`, `test`)"));
        assert_eq!(on(Host::Github, &second).update(&done), Update::Same);
        // Its checks run again: it keeps their result, else an edit that starts a check would
        // go on forever.
        assert_eq!(on(Host::Github, &second).update(&running), Update::Same);

        let failed = updated(&second, &head("bbbb", Found::Failed));
        assert_eq!(failed, with("`bbbb`: one or more of its checks failed"));
    }

    #[test]
    fn a_description_whose_marks_were_removed_or_broken_is_never_updated() {
        let text = compose(&written("Adds export."), OWN, Host::Github).unwrap();
        for text in [
            OWN.to_owned(),
            String::new(),
            text.replace(START, ""),
            text.replace(END, ""),
            text.replace(END, "<!-- proofkin:pull-request en"),
            format!("{text}\n\n{text}"),
            format!("{END}\n\nIt ran.\n\n{START}"),
        ] {
            for host in [Host::Github, Host::AzureRepos] {
                let update = on(host, &text).update(&head("aaaa", passed(&["build"])));
                assert_eq!(update, Update::Unmarked, "{text}");
            }
        }
    }

    #[test]
    fn an_update_over_the_hosts_limit_isnt_made_until_it_fits() {
        let own = marked(OWN);
        let head = head("aaaa", passed(&["build"]));
        let more = len(&updated(&own, &head)) - len(&own);
        for (host, max) in [(Host::Github, 65_536), (Host::AzureRepos, 4_000)] {
            // Hosts count a character outside the basic plane as two.
            let fits = format!("{own}😀{}", "x".repeat(max - more - len(&own) - 2));
            let Update::To(text) = on(host, &fits).update(&head) else {
                panic!("{host:?}");
            };
            assert_eq!(len(&text), max);
            let expected = format!(
                "the pull request's description wasn't updated with its head commit `aaaa` and \
                 its checks: it would have {} characters, and {} keeps {max}",
                max + 1,
                host.name()
            );
            let update = on(host, &format!("{fits}x")).update(&head);
            assert_eq!(update, Update::NoRoom(expected));
        }
    }

    #[test]
    fn a_description_cut_when_opened_has_room_for_the_longest_line_on_its_head() {
        let long = "😀".repeat(60);
        let names = [long.as_str(); 1_000];
        let head = head("aaaaaaaaaaaa", passed(&names));
        for host in [Host::Github, Host::AzureRepos] {
            let text = written(&"It adds export. ".repeat(6_000));
            let opened = compose(&text, OWN, host).unwrap();
            assert!(opened.contains("…(cut: "), "{opened}");
            let Update::To(text) = on(host, &opened).update(&head) else {
                panic!("{host:?}");
            };
            assert!(text.contains(" and 995 more)."), "{text}");
            let own = own_part(&opened).unwrap();
            assert!(text.starts_with(&opened[..own.start]));
        }
    }

    #[test]
    fn a_checks_name_is_shown_as_code_and_cant_break_proofkins_part() {
        let check = |name: &str| super::super::merge_rules::HeadCheck {
            name: name.into(),
            state: CheckState::Passed,
        };
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let now = Status {
            ci_started: true,
            head_checks: Some(vec![
                check("@team `x`\r\n**Head commit** `y"),
                check("proofkin"),
                check(END),
                check(&secret),
            ]),
            ..Status::default()
        };
        let text = marked(OWN);
        let out = updated(&text, &HeadChecks::of(&now, &"a".repeat(40)));
        assert_eq!(own_part(&out), Some(0..out.len()), "{out}");
        assert!(!out.contains(&secret), "{out}");
        assert_eq!(out.lines().count(), text.lines().count() + 2, "{out}");
        assert!(
            out.contains("\n**Head commit** `aaaaaaaaaaaa`: its checks passed (`unnamed`, "),
            "{out}"
        );
        assert!(out.contains("`@team  x   **Head commit**  y`"), "{out}");
        assert!(!out.contains("`proofkin`"), "{out}");
    }

    /// A repository of its own with `files` on `main`, at its commit.
    async fn repository(files: &[(&str, &str)]) -> (tempfile::TempDir, Repo, String) {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        git(dir.path(), &["init", "-q", "--initial-branch=main"])
            .await
            .unwrap();
        git(dir.path(), &["add", "."]).await.unwrap();
        let identity = ["-c", "user.name=t", "-c", "user.email=t@t.test"];
        let commit = ["commit", "-q", "--allow-empty", "-m", "Files"];
        git(dir.path(), &[&identity[..], &commit[..]].concat())
            .await
            .unwrap();
        let head = git(dir.path(), &["rev-parse", "HEAD"]).await.unwrap();
        let repo = Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: dir.path().to_owned(),
            branch: "main".into(),
        };
        (dir, repo, head.trim().to_owned())
    }

    async fn used(host: Host, branch: &str, files: &[(&str, &str)]) -> Template {
        let (_dir, mut repo, commit) = repository(files).await;
        repo.branch = branch.into();
        template(host, &repo, &commit).await.unwrap()
    }

    #[tokio::test]
    async fn github_reads_a_single_template_in_its_folders_whatever_its_case() {
        for path in [
            ".github/PULL_REQUEST_TEMPLATE.md",
            "Pull_Request_Template.md",
            "docs/pull_request_template.txt",
        ] {
            let files = [(path, "The one"), ("README.md", "x")];
            let found = used(Host::Github, "main", &files).await;
            assert_eq!(found, Template::Used("The one".into()), "{path}");
        }
        let both = [
            ("docs/pull_request_template.md", "docs"),
            (".github/pull_request_template.md", "github"),
            (".github/PULL_REQUEST_TEMPLATE/bug.md", "bug"),
        ];
        let found = used(Host::Github, "main", &both).await;
        assert_eq!(found, Template::Used("github".into()));
        let several = [
            (".github/PULL_REQUEST_TEMPLATE/bug.md", "bug"),
            (".github/PULL_REQUEST_TEMPLATE/feature.md", "feature"),
        ];
        assert_eq!(
            used(Host::Github, "main", &several).await,
            Template::Several(vec![
                ".github/PULL_REQUEST_TEMPLATE/bug.md".into(),
                ".github/PULL_REQUEST_TEMPLATE/feature.md".into(),
            ])
        );
        let azure = [(".azuredevops/pull_request_template.md", "azure")];
        assert_eq!(used(Host::Github, "main", &azure).await, Template::None);
    }

    #[tokio::test]
    async fn azure_repos_reads_its_target_branchs_template_before_the_default_one() {
        let files = [
            (".azuredevops/pull_request_template.md", "default"),
            ("docs/pull_request_template/branches/release.md", "release"),
            ("docs/pull_request_template/branches/dev/next.txt", "next"),
            ("docs/pull_request_template/other.md", "other"),
            (
                "docs/pull_request_template/branches/release/october.md",
                "october",
            ),
        ];
        for (branch, text) in [
            ("release", "release"),
            ("release/1.0", "release"),
            ("release/october/week1", "october"),
            ("release/may/week1", "release"),
            ("dev/next", "next"),
            ("main", "default"),
        ] {
            let found = used(Host::AzureRepos, branch, &files).await;
            assert_eq!(found, Template::Used(text.into()), "{branch}");
        }
        assert_eq!(
            used(Host::AzureRepos, "main", &files[1..]).await,
            Template::Several(vec![
                "docs/pull_request_template/other.md".into(),
                "docs/pull_request_template/branches/release.md".into(),
            ])
        );
        let github = [(".github/pull_request_template.md", "github")];
        let found = used(Host::AzureRepos, "main", &github).await;
        assert_eq!(found, Template::None);
    }

    #[tokio::test]
    async fn templates_are_the_default_branchs_whatever_branch_a_pull_request_goes_into() {
        let (origin, ..) = repository(&[
            (".github/pull_request_template.md", "main's"),
            (
                ".azuredevops/pull_request_template/branches/release.md",
                "main's for release",
            ),
        ])
        .await;
        for args in [
            &["checkout", "-q", "-b", "release/1.0"][..],
            &["rm", "-q", "-r", ".azuredevops"],
        ] {
            git(origin.path(), args).await.unwrap();
        }
        let path = origin.path().join(".github/pull_request_template.md");
        std::fs::write(path, "release's").unwrap();
        for args in [
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t.test",
                "commit",
                "-q",
                "-a",
                "-m",
                "Release",
            ][..],
            &["checkout", "-q", "main"],
        ] {
            git(origin.path(), args).await.unwrap();
        }

        let (_clone, mut repo, commit) = repository(&[]).await;
        let url = origin.path().to_str().unwrap();
        git(&repo.path, &["remote", "add", "origin", url])
            .await
            .unwrap();
        repo.branch = "release/1.0".into();
        let creds = GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: "x".into(),
        };
        let ask: PullRequestAsk = serde_json::from_value(serde_json::json!({
            "branch": "p2p/boss/1-1", "commit": commit, "title": "Work",
        }))
        .unwrap();
        let asked = Asked {
            step: Some("ship".into()),
            ..Asked::default()
        };
        for (host, text) in [
            (Host::Github, "main's"),
            (Host::AzureRepos, "main's for release"),
        ] {
            let opening = opening(host, &repo, &ask, &asked, &creds).await;
            assert_eq!(opening.first, Some(First::Template(text.into())));
            assert_eq!(opening.note, None);
        }

        // Its HEAD is no branch: the target branch's template doesn't stand in for the default's.
        git(origin.path(), &["checkout", "-q", "--detach"])
            .await
            .unwrap();
        for host in [Host::Github, Host::AzureRepos] {
            let opening = opening(host, &repo, &ask, &asked, &creds).await;
            assert_eq!(opening.first, None);
            assert_eq!(
                opening.note.as_deref(),
                Some(
                    "no pull request template was used: couldn't find the repository's default \
                     branch (its host names none)"
                )
            );
        }

        let gone = origin.path().join("gone");
        let url = gone.to_str().unwrap();
        git(&repo.path, &["remote", "set-url", "origin", url])
            .await
            .unwrap();
        let opening = opening(Host::Github, &repo, &ask, &asked, &creds).await;
        assert_eq!(opening.first, None);
        let note = opening.note.unwrap();
        let said =
            "no pull request template was used: couldn't find the repository's default branch (";
        assert!(note.starts_with(said), "{note}");
    }
}
