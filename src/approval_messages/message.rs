//! The message that asks code owners for an approval (#4783): one repository's pull requests
//! that wait only for someone else's approval, as facts in and formatted text out. Nothing is
//! read or sent here.
//!
//! [`render`] gives a Teams channel message in the shape Microsoft Graph takes for
//! `/teams/{team}/channels/{channel}/messages` (HTML, with its mentions beside it) and the same
//! message as plain text for previews. Both come from one list of blocks, so they say the same.
//! A detail the message always has and the facts lack is an error that names it
//! ([`Refused::Missing`]), never a message without it.
//!
//! What a pull request says is untrusted. Its title and description become plain text on one
//! line: hidden characters and links go, secrets are redacted, every `@` becomes a fullwidth
//! `＠` that mentions no one, and it is cut. Code blocks, diffs, logs, tables and HTML in a
//! description are left out. The only links are the pull requests' own, checked against the
//! repository.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::LazyLock;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use regex::Regex;
use serde_json::{Value, json};

use crate::pulls::retry::PullRef;
use crate::redact::redact;
use crate::repo_account::RepoHost;
use crate::runs::one_line;
use crate::standin::teams_html::escape;

/// The most pull requests in one message.
pub const MAX_PULLS: usize = 10;
/// The most bytes of a message as it is sent, its HTML and mentions as JSON in UTF-8: Teams'
/// limit is about 28 KB.
pub const MAX_BYTES: usize = 28_000;
/// The most people named for a pull request.
pub const MAX_PEOPLE: usize = 5;
/// The most characters of a pull request's title.
pub const MAX_TITLE_CHARS: usize = 150;
/// The most points that say what a pull request changes, and the most characters of each.
const MAX_POINTS: usize = 3;
const MAX_POINT_CHARS: usize = 160;
const MAX_FOLDERS: usize = 4;
const MAX_FOLDER_CHARS: usize = 80;
const MAX_ISSUES: usize = 3;
const MAX_NAME_CHARS: usize = 60;
const MAX_REPOSITORY_CHARS: usize = 200;

/// How much of each pull request's details a message holds.
struct Room {
    title_chars: usize,
    points: usize,
    point_chars: usize,
    folders: usize,
    folder_chars: usize,
    issues: usize,
    people: usize,
}

/// From all that a message may hold to the least that still says each detail: it has the first
/// with which it fits in [`MAX_BYTES`].
const ROOMS: [Room; 4] = [
    Room {
        title_chars: MAX_TITLE_CHARS,
        points: MAX_POINTS,
        point_chars: MAX_POINT_CHARS,
        folders: MAX_FOLDERS,
        folder_chars: MAX_FOLDER_CHARS,
        issues: MAX_ISSUES,
        people: MAX_PEOPLE,
    },
    Room {
        title_chars: 100,
        points: 2,
        point_chars: 100,
        folders: 2,
        folder_chars: 60,
        issues: 2,
        people: 3,
    },
    Room {
        title_chars: 80,
        points: 1,
        point_chars: 80,
        folders: 1,
        folder_chars: 50,
        issues: 1,
        people: 2,
    },
    Room {
        title_chars: 50,
        points: 1,
        point_chars: 50,
        folders: 1,
        folder_chars: 30,
        issues: 1,
        people: 1,
    },
];

/// The facts of one repository's message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    /// The repository's host, such as `github.com`.
    pub host: String,
    /// `owner/repo`, or `organization/project/repo` on Azure Repos.
    pub repository: String,
    /// Who asks: the owner Proofkin sends it for.
    pub asked_by: String,
    /// In any order: the message lists a pull request after the one it builds on.
    pub pulls: Vec<PullRequest>,
    /// How many more changes wait for these pull requests, when known.
    pub holding_up: Option<usize>,
    /// The channel to mention as a whole, only when the owner chose that.
    pub mention_channel: Option<Channel>,
    /// Whether it reminds of a message that asked for the same approvals.
    pub reminder: bool,
}

/// The facts of one pull request. An empty or absent one that the message always has stops it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequest {
    /// Always there.
    pub number: u64,
    /// Always there. Untrusted.
    pub title: String,
    /// Always there: its own page on the message's host, in the message's repository.
    pub url: String,
    /// Its description, as its host gives it (Markdown). Untrusted: what changes is up to three
    /// short points of it, or the title when it says nothing about that.
    pub description: String,
    /// Always there.
    pub checks: Option<Checks>,
    /// Always there: how many review comments are unresolved.
    pub open_comments: Option<usize>,
    /// Always there.
    pub needs: Option<Needs>,
    /// Always there: who can give the approval. At most [`MAX_PEOPLE`] are named, those with a
    /// Teams account first.
    pub people: Vec<Person>,
    /// The issues it fixes, when known.
    pub fixes: Vec<Issue>,
    pub size: Option<Size>,
    /// The number of the pull request it builds on, when it builds on one.
    pub builds_on: Option<u64>,
    pub after_approval: Option<AfterApproval>,
}

/// The state of a pull request's required checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checks {
    Passed,
    /// The repository requires none.
    NoneRequired,
    Running(usize),
    Failed(usize),
}

/// The approval the base branch's policy still needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Needs {
    /// How many approvals are missing; none when the policy only says that one is.
    pub approvals: Option<u32>,
    pub from: Approver,
    /// Whether it must be someone other than the last pusher. It is never the author.
    pub not_last_pusher: bool,
}

/// Whose approval counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approver {
    /// Anyone who may review it, for all its files.
    Anyone,
    /// A code owner of each of these changed folders, as the owners file writes them.
    CodeOwners(Vec<String>),
}

/// Someone who can approve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// Their Microsoft Entra object ID, once the owner confirmed who they are with an address
    /// (see [`super::people`]): they are mentioned. Anyone else is shown as a plain name.
    pub user_id: Option<String>,
    /// The login the owner confirmed them for, which no message shows.
    pub login: Option<String>,
}

impl Person {
    /// All that a message shows of them: two logins confirmed for one person show the same.
    fn shown(&self) -> (&str, Option<&str>) {
        (&self.name, self.user_id.as_deref())
    }
}

/// A person's `name` as messages show it.
pub(super) fn shown_name(name: &str) -> String {
    let name = plain(name, MAX_NAME_CHARS);
    name.trim_start_matches('＠').to_owned()
}

/// An issue a pull request fixes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// Its repository, when it isn't the message's.
    pub repository: Option<String>,
    pub number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Size {
    pub files: usize,
    pub added: usize,
    pub removed: usize,
    /// The folder with most of the changes.
    pub mostly: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterApproval {
    ProofkinMerges,
    /// The one who asks merges it.
    OwnerMerges,
}

/// A Teams channel, to mention as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub name: String,
}

/// A detail every message has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Repository,
    AskedBy,
    PullRequests,
    Number,
    Title,
    Link,
    Checks,
    Comments,
    Needs,
    Folders,
    People,
}

impl fmt::Display for Detail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Repository => "the repository",
            Self::AskedBy => "who asks for the approval",
            Self::PullRequests => "a pull request",
            Self::Number => "its number",
            Self::Title => "its title",
            Self::Link => "a link to it in the message's repository",
            Self::Checks => "the state of its checks",
            Self::Comments => "the state of its review comments",
            Self::Needs => "which approval it still needs",
            Self::Folders => "which folders need the approval",
            Self::People => "who can approve it",
        })
    }
}

/// Why there is no message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// A detail every message has is missing: of pull request `pull`, or of the whole message.
    Missing { pull: Option<u64>, detail: Detail },
    /// More pull requests than one message holds ([`MAX_PULLS`]).
    TooManyPulls(usize),
    /// So many bytes, more than Teams takes ([`MAX_BYTES`]), with its details as short as they
    /// get.
    TooLong(usize),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { pull, detail } => {
                f.write_str("the approval message can't be written: ")?;
                if let Some(number) = pull {
                    write!(f, "for PR {number}, ")?;
                }
                write!(f, "{detail} is missing")
            }
            Self::TooManyPulls(count) => write!(
                f,
                "one approval message holds at most {MAX_PULLS} pull requests, not {count}"
            ),
            Self::TooLong(bytes) => write!(
                f,
                "the approval message is too long for Teams: {bytes} bytes, of at most \
                 {MAX_BYTES}, even with its details shortened; ask for fewer pull requests at once"
            ),
        }
    }
}

impl std::error::Error for Refused {}

impl Refused {
    /// Why there is no message, with what fixes it when a person can: `host` is the
    /// repository's.
    pub fn why_and_fix(&self, host: &str) -> String {
        let Self::Missing {
            detail: Detail::People,
            ..
        } = self
        else {
            return self.to_string();
        };
        let fix = match RepoHost::of_host(host) {
            RepoHost::Github => {
                "name someone else who may approve its files in the repository's CODEOWNERS"
            }
            RepoHost::AzureRepos => {
                "add a reviewer whose approval its branch policies count, other than its author"
            }
        };
        format!("{self}: {fix}")
    }
}

/// A message, ready to show or to send.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    /// The Teams message's HTML. Its `<at id>`s are the entries of `mentions`.
    pub html: String,
    /// The mentions, as Microsoft Graph's `chatMessageMention`s.
    pub mentions: Vec<Value>,
    /// The same message as plain text, `@` before each person it mentions.
    pub text: String,
    /// The pull requests it asks for, in its order.
    pub pulls: Vec<AskedFor>,
    /// Those it names as the owner confirmed them, each with their login.
    pub confirmed: Vec<Person>,
    /// See [`Message::reminder`].
    pub reminder: bool,
}

/// A pull request a message asks for, as the message says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedFor {
    pub number: u64,
    pub url: String,
    /// The people it names who can approve it.
    pub people: Vec<String>,
}

impl Rendered {
    /// Whether it mentions the channel as a whole, which notifies everyone in it.
    pub fn mentions_channel(&self) -> bool {
        (self.mentions.iter()).any(|mention| mention["mentioned"]["conversation"].is_object())
    }

    /// The body of the `create_entity` call that would post it in a channel.
    pub fn teams_body(&self) -> Value {
        let mut body = json!({ "body": { "contentType": "html", "content": self.html } });
        if !self.mentions.is_empty() {
            body["mentions"] = json!(self.mentions);
        }
        body
    }

    /// Its HTML for a mail, which can mention no one: a name after an `@` for each mention.
    pub fn mail_html(&self) -> String {
        // The message's own words are escaped, so these tags are only its mentions'.
        let mut html = self.html.replace("</at>", "</b>");
        for mention in &self.mentions {
            html = html.replace(&format!("<at id=\"{}\">", mention["id"]), "<b>@");
        }
        html
    }
}

/// `message` as a Teams channel message and as plain text, or why it can't be written. One too
/// long for Teams has its details shortened until it fits.
pub fn render(message: &Message) -> Result<Rendered, Refused> {
    let mut bytes = 0;
    for room in &ROOMS {
        let rendered = render_in(message, room)?;
        bytes = rendered.teams_body().to_string().len();
        if bytes <= MAX_BYTES {
            return Ok(rendered);
        }
    }
    Err(Refused::TooLong(bytes))
}

/// [`render`] with the details that `room` holds, however long that is.
fn render_in(message: &Message, room: &Room) -> Result<Rendered, Refused> {
    let missing = |detail| Refused::Missing { pull: None, detail };
    let repository = path(&message.repository, MAX_REPOSITORY_CHARS);
    if repository.is_empty() || message.host.trim().is_empty() {
        return Err(missing(Detail::Repository));
    }
    let asked_by = plain(&message.asked_by, MAX_NAME_CHARS);
    if asked_by.is_empty() {
        return Err(missing(Detail::AskedBy));
    }
    let count = message.pulls.len();
    match count {
        0 => return Err(missing(Detail::PullRequests)),
        1..=MAX_PULLS => {}
        _ => return Err(Refused::TooManyPulls(count)),
    }
    let pulls = in_order(&message.pulls)
        .into_iter()
        .map(|pull| Checked::of(message, pull, room))
        .collect::<Result<Vec<_>, _>>()?;

    let mut mentions = Mentions::default();
    let needed = match message.reminder {
        true => "Reminder: approval still needed for",
        false => "Approval needed:",
    };
    let mut blocks = vec![Block::Title(format!(
        "{needed} {} in {repository}",
        counted(count, "pull request")
    ))];
    if let Some(channel) = &message.mention_channel {
        blocks.push(Block::Paragraph(vec![
            Span::text("For everyone in "),
            mentions.channel(channel),
        ]));
    }
    // What is the same for every pull request is said once, at the end.
    let same_people = pulls.iter().all(|pull| {
        let first = pulls[0].people.iter().map(Person::shown);
        pull.people.iter().map(Person::shown).eq(first)
    });
    let after = |pull: &Checked| pull.facts.after_approval;
    let same_after = pulls.iter().all(|pull| after(pull) == after(&pulls[0]));
    let merges = |after: AfterApproval, what: &str| {
        let who = match after {
            AfterApproval::ProofkinMerges => "Proofkin",
            AfterApproval::OwnerMerges => &asked_by,
        };
        Fact::new("After approval", format!("{who} merges {what}"))
    };
    for (at, pull) in pulls.iter().enumerate() {
        blocks.push(Block::Pull {
            place: (count > 1).then_some(at + 1),
            words: format!("PR {}: {}", pull.facts.number, pull.title),
            href: pull.href.clone(),
        });
        let mut facts = pull.about(&pulls[..at], &pulls, room);
        if !same_people {
            facts.push(mentions.who_can_approve(&pull.people, room));
        }
        if !same_after && let Some(after) = after(pull) {
            facts.push(merges(after, "it"));
        }
        blocks.push(Block::Facts(facts));
    }
    let mut shared = Vec::new();
    if same_people {
        shared.push(mentions.who_can_approve(&pulls[0].people, room));
    }
    if same_after && let Some(after) = after(&pulls[0]) {
        shared.push(merges(
            after,
            if count == 1 { "it" } else { "each of them" },
        ));
    }
    if let Some(waiting) = message.holding_up.filter(|&waiting| waiting > 0) {
        shared.push(Fact::new("Holding up", counted(waiting, "more change")));
    }
    if !shared.is_empty() {
        blocks.push(Block::Facts(shared));
    }
    let site = match RepoHost::of_host(&message.host) {
        RepoHost::Github => "GitHub",
        RepoHost::AzureRepos => "Azure Repos",
    };
    blocks.push(Block::Paragraph(vec![Span::text(format!(
        "Sent by Proofkin for {asked_by}. Approve on {site}: a reply here isn't an approval."
    ))]));
    Ok(Rendered {
        html: html(&blocks),
        mentions: mentions.entries,
        text: text(&blocks),
        reminder: message.reminder,
        confirmed: (pulls.iter())
            .flat_map(|pull| named(&pull.people, room))
            .filter(|person| person.login.is_some())
            .cloned()
            .collect(),
        pulls: pulls
            .iter()
            .map(|pull| AskedFor {
                number: pull.facts.number,
                url: pull.href.clone(),
                people: named(&pull.people, room)
                    .iter()
                    .map(|person| person.name.clone())
                    .collect(),
            })
            .collect(),
    })
}

/// Made-up facts for the test message and the preview: two pull requests, the second built on
/// the first. Its people aren't confirmed, so it mentions no one.
pub fn sample() -> Message {
    let person = |name: &str| Person {
        name: name.to_owned(),
        user_id: None,
        login: None,
    };
    let first = PullRequest {
        number: 101,
        title: "Keep the cart when a session expires".to_owned(),
        url: "https://github.com/acme/shop/pull/101".to_owned(),
        description: "A signed-out shopper finds the same cart after signing in.".to_owned(),
        checks: Some(Checks::Passed),
        open_comments: Some(0),
        needs: Some(Needs {
            approvals: Some(1),
            from: Approver::CodeOwners(vec!["src/cart/".to_owned()]),
            not_last_pusher: true,
        }),
        people: ["Ana Silva", "Ben Okafor", "Chris Lee"]
            .map(person)
            .to_vec(),
        fixes: vec![Issue {
            repository: None,
            number: 98,
        }],
        size: Some(Size {
            files: 6,
            added: 140,
            removed: 22,
            mostly: Some("src/cart/".to_owned()),
        }),
        builds_on: None,
        after_approval: Some(AfterApproval::ProofkinMerges),
    };
    let second = PullRequest {
        number: 102,
        title: "Say how long a cart is kept".to_owned(),
        url: "https://github.com/acme/shop/pull/102".to_owned(),
        description: "- The cart page says when the cart expires\n\
                      - The reminder mail says it too"
            .to_owned(),
        fixes: Vec::new(),
        size: Some(Size {
            files: 2,
            added: 31,
            removed: 4,
            mostly: Some("src/cart/".to_owned()),
        }),
        builds_on: Some(101),
        ..first.clone()
    };
    Message {
        host: "github.com".to_owned(),
        repository: "acme/shop".to_owned(),
        asked_by: "Dana Reyes".to_owned(),
        pulls: vec![first, second],
        holding_up: Some(3),
        mention_channel: None,
        reminder: false,
    }
}

/// `pulls` in the order to approve them: as given, but each after the one it builds on. Pull
/// requests that claim to build on each other stay in some order, each once.
fn in_order(pulls: &[PullRequest]) -> Vec<&PullRequest> {
    let mut placed = vec![false; pulls.len()];
    let mut order = Vec::with_capacity(pulls.len());
    for start in 0..pulls.len() {
        let mut stack = Vec::new();
        let mut next = Some(start);
        while let Some(at) = next.filter(|at| !placed[*at] && !stack.contains(at)) {
            stack.push(at);
            next = pulls[at]
                .builds_on
                .and_then(|base| pulls.iter().position(|pull| pull.number == base));
        }
        for at in stack.into_iter().rev() {
            placed[at] = true;
            order.push(&pulls[at]);
        }
    }
    order
}

/// Those of `people` that a message names, as `room` holds.
fn named<'a>(people: &'a [Person], room: &Room) -> &'a [Person] {
    &people[..people.len().min(room.people)]
}

/// A pull request with every detail a message always has, cleaned.
struct Checked<'a> {
    facts: &'a PullRequest,
    title: String,
    href: String,
    checks: Checks,
    open_comments: usize,
    needs: String,
    people: Vec<Person>,
}

impl<'a> Checked<'a> {
    fn of(message: &Message, facts: &'a PullRequest, room: &Room) -> Result<Self, Refused> {
        let missing = |detail| Refused::Missing {
            pull: (facts.number > 0).then_some(facts.number),
            detail,
        };
        if facts.number == 0 {
            return Err(missing(Detail::Number));
        }
        let title = plain(&facts.title, room.title_chars);
        if title.is_empty() {
            return Err(missing(Detail::Title));
        }
        let own = PullRef {
            number: facts.number,
            url: facts.url.clone(),
        }
        .in_repo(message.host.trim(), message.repository.trim());
        // As the parser that checked it reads it, not as it was written.
        let href = reqwest::Url::parse(facts.url.trim_end_matches('/'))
            .ok()
            .filter(|_| own)
            .ok_or_else(|| missing(Detail::Link))?;
        let checks = facts.checks.ok_or_else(|| missing(Detail::Checks))?;
        let open_comments = facts
            .open_comments
            .ok_or_else(|| missing(Detail::Comments))?;
        let needs = facts
            .needs
            .as_ref()
            .filter(|needs| needs.approvals != Some(0))
            .ok_or_else(|| missing(Detail::Needs))?
            .words(room)
            .ok_or_else(|| missing(Detail::Folders))?;
        let mut people: Vec<Person> = Vec::new();
        for person in &facts.people {
            let person = Person {
                name: shown_name(&person.name),
                user_id: person.user_id.clone().filter(|id| !id.trim().is_empty()),
                login: person.login.clone(),
            };
            let listed = people.iter().any(|known| known.shown() == person.shown());
            if !person.name.is_empty() && !listed {
                people.push(person);
            }
        }
        if people.is_empty() {
            return Err(missing(Detail::People));
        }
        people.sort_by_key(|person| person.user_id.is_none());
        Ok(Self {
            facts,
            title,
            href: href.into(),
            checks,
            open_comments,
            needs,
            people,
        })
    }

    /// What the message says about it alone, listed after `before`, of `all`, as `room` holds.
    fn about(&self, before: &[Checked], all: &[Checked], room: &Room) -> Vec<Fact> {
        let mut facts = Vec::new();
        let listed = |pulls: &[Checked], number| pulls.iter().any(|p| p.facts.number == number);
        if let Some(base) = self
            .facts
            .builds_on
            .filter(|&base| listed(before, base) || !listed(all, base))
        {
            let words = format!("PR {base}, which it builds on");
            facts.push(Fact::new("Approve after", words));
        }
        let mut points = points(&self.facts.description, room);
        facts.push(match points.len() {
            0 => Fact::new("What changes", self.title.clone()),
            1 => Fact::new("What changes", points.remove(0)),
            _ => Fact {
                label: "What changes",
                value: Vec::new(),
                points,
            },
        });
        let fixes = self.facts.fixes.iter();
        let issues: Vec<String> = fixes.map(|issue| issue.words(room)).collect();
        if !issues.is_empty() {
            let words = format!("fixes {}", listing(&issues, room.issues));
            facts.push(Fact::new("Why", words));
        }
        if let Some(size) = &self.facts.size {
            facts.push(Fact::new("Size", size.words(room)));
        }
        let checks = match self.checks {
            Checks::Passed => "all passed".to_owned(),
            Checks::NoneRequired => "none required".to_owned(),
            Checks::Running(count) => format!("{count} still running"),
            Checks::Failed(count) => format!("{count} failed"),
        };
        let comments = match self.open_comments {
            0 => "review comments all resolved".to_owned(),
            count => format!("{} unresolved", counted(count, "review comment")),
        };
        facts.push(Fact::new("Checks", format!("{checks}; {comments}")));
        facts.push(Fact::new("Needs", self.needs.clone()));
        facts
    }
}

impl Needs {
    /// In words, or none when it is a code owner's and no folder is named.
    fn words(&self, room: &Room) -> Option<String> {
        let approvals = match self.approvals {
            None => "an approval".to_owned(),
            Some(count) => counted(count as usize, "approval"),
        };
        let not = if self.not_last_pusher {
            "not the author or the last pusher"
        } else {
            "not the author"
        };
        let from = match &self.from {
            Approver::Anyone => "for all its files, from someone who may review it".to_owned(),
            Approver::CodeOwners(folders) => {
                let folders: Vec<String> = folders
                    .iter()
                    .map(|folder| path(folder, room.folder_chars))
                    .filter(|folder| !folder.is_empty())
                    .map(|folder| match folder.as_str() {
                        "*" => "all files".to_owned(),
                        _ => folder,
                    })
                    .collect();
                if folders.is_empty() {
                    return None;
                }
                let from = if self.approvals.is_some_and(|count| count > 1) {
                    "including"
                } else {
                    "from"
                };
                format!("{from} a code owner of {}", listing(&folders, room.folders))
            }
        };
        Some(format!("{approvals} {from}, {not}"))
    }
}

impl Issue {
    fn words(&self, room: &Room) -> String {
        let repository = self
            .repository
            .as_deref()
            .map(|repository| path(repository, room.folder_chars))
            .filter(|repository| !repository.is_empty());
        match repository {
            Some(repository) => format!("issue {} in {repository}", self.number),
            None => format!("issue {}", self.number),
        }
    }
}

impl Size {
    /// In words: a screen reader may skip the signs of "+140 -22".
    fn words(&self, room: &Room) -> String {
        let mut words = format!(
            "{}, {} added, {} removed",
            counted(self.files, "file"),
            counted(self.added, "line"),
            self.removed
        );
        let mostly = self.mostly.as_deref().map(|p| path(p, room.folder_chars));
        if let Some(folder) = mostly.filter(|folder| !folder.is_empty()) {
            words += &format!(", mostly {folder}");
        }
        words
    }
}

/// `count` of `what`: "1 file", "2 files".
fn counted(count: usize, what: &str) -> String {
    format!("{count} {what}{}", if count == 1 { "" } else { "s" })
}

/// "a, b and c", at most `most` of them: "a, b and 3 more".
pub(super) fn listing(items: &[String], most: usize) -> String {
    let mut shown: Vec<String> = items.iter().take(most).cloned().collect();
    if items.len() > most {
        shown.push(format!("{} more", items.len() - most));
    }
    match shown.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => shown.concat(),
    }
}

/// A Markdown link or image to somewhere: its words are kept.
static MARKDOWN_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)!?\[([^\]]*)\]\((?:[a-z][a-z0-9+.-]*:|www\.|[/#])[^()\s]*\)")
        .expect("valid regex")
});

/// What Teams, Outlook or a phone may turn into a link: an address with a scheme, one that
/// starts with `www.`, a mail, phone or app link, and a Windows network path.
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
        (?: [a-z][a-z0-9+.-]*:// | \bwww\. | \bfile:[/\\]
          | \b(?:mailto|tel|callto|sips?|sms|msteams|ms-[a-z-]+): | \\\\[\w.-]+\\ )
        [^\s<>"'`)\]]*"#,
    )
    .expect("valid regex")
});

/// An address without a scheme: a host under a common top-level domain, then a path.
static BARE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
        (^|[^\w./\\-])
        (?:[\w-]+\.)+(?:com|net|org|io|dev|app|ai|co|me|info|biz|xyz|link|site|online|top)
        (?::\d+)?[/?][^\s<>"'`)\]]*"#,
    )
    .expect("valid regex")
});

const LINK_REMOVED: &str = "(link removed)";

/// Untrusted `text` as plain text on one line, at most `max` characters: without hidden
/// characters, secrets, links or an `@` that could mention someone.
fn plain(text: &str, max: usize) -> String {
    let text = unlinked(text);
    let text = BARE_LINK.replace_all(&text, format!("${{1}}{LINK_REMOVED}"));
    cut(&text.replace('@', "＠"), max)
}

/// [`plain`] for a folder or a repository, whose first part may look like a host
/// (`Shop.Net/Cart/`).
fn path(text: &str, max: usize) -> String {
    cut(&unlinked(text).replace('@', "＠"), max)
}

fn unlinked(text: &str) -> String {
    let text = redact(&one_line(&visible(text))).0;
    let text = MARKDOWN_LINK.replace_all(&text, "$1");
    LINK.replace_all(&text, LINK_REMOVED).into_owned()
}

/// `text` without control and hidden characters, its white space aside. A joiner stays only
/// between characters that aren't ASCII, as emoji and Persian need it: elsewhere it could split
/// a secret or an address, so that it isn't recognized.
fn visible(text: &str) -> String {
    let text = crate::hidden::strip(text).text;
    let chars: Vec<char> = text.chars().collect();
    let ascii = |at: Option<usize>| at.and_then(|at| chars.get(at)).is_none_or(char::is_ascii);
    chars
        .iter()
        .enumerate()
        .filter(|&(at, c)| match c {
            '\u{200C}' | '\u{200D}' => !ascii(at.checked_sub(1)) && !ascii(Some(at + 1)),
            c => c.is_whitespace() || !c.is_control(),
        })
        .map(|(_, c)| *c)
        .collect()
}

fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// A line of a diff or a log: what comes with it isn't a summary.
static OUTPUT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?xm)^\s*(?:
            diff\ --git\  | @@\ -\d | ---\ (?:[ab]/|/dev/) | \+\+\+\ (?:[ab]/|/dev/)
          | index\ [0-9a-f]{7,}\.\. | \[?\d{4}-\d\d-\d\d[T\ ]\d\d:\d\d
          | thread\ '.*'\ .*panicked | Traceback\ \( | error(?:\[\w+\])?:\  )",
    )
    .expect("valid regex")
});

/// A line that only names the issues or pull requests it closes or follows.
static REFERENCE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)^\s*(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?|refs?|references|supersedes|part\ of)
        :?(?:\s+(?:and\s+)?\S*(?:\#|/)\d+[,.;]?)+\s*$",
    )
    .expect("valid regex")
});

/// How the description Proofkin writes starts (see [`crate::pulls::description`]): it says who
/// asked, not what changes.
const PROOFKIN_OPENED: &str = "Opened by Proofkin for ";

/// A part of a description under one heading, or before the first.
#[derive(Default)]
struct Section {
    heading: String,
    points: Vec<String>,
    /// Whether a diff, a log or Proofkin's own words came: the rest of it is left out.
    ended: bool,
}

impl Section {
    fn add(&mut self, block: &str, room: &Room) {
        if self.ended || block.trim_start().starts_with(PROOFKIN_OPENED) {
            self.ended = true;
            return;
        }
        if OUTPUT_LINE.is_match(block) {
            self.ended = true;
            return;
        }
        let lines: Vec<&str> = block
            .lines()
            .filter(|line| !REFERENCE_LINE.is_match(line))
            .collect();
        let point = plain(&lines.join(" "), room.point_chars);
        // Words that only introduce the list after them say nothing alone.
        let says = point.chars().any(char::is_alphanumeric) && !point.ends_with(':');
        if says && point != LINK_REMOVED && self.points.len() < room.points {
            self.points.push(point);
        }
    }

    fn is(&self, headings: &[&str]) -> bool {
        let heading = self.heading.trim().trim_end_matches(':').to_lowercase();
        headings.contains(&heading.as_str())
    }
}

const SUMMARY: [&str; 6] = [
    "summary",
    "what changes",
    "what changed",
    "changes",
    "overview",
    "description",
];

/// Headings of what isn't about the change itself.
const NOT_CHANGES: [&str; 13] = [
    "sign-offs",
    "why",
    "motivation",
    "background",
    "test plan",
    "testing",
    "tests",
    "how to test",
    "checklist",
    "logs",
    "log",
    "output",
    "diff",
];

/// The short points of `description` (Markdown) that say what changes, as many as `room` holds:
/// those under its summary's heading, or else of its first part that has any.
fn points(description: &str, room: &Room) -> Vec<String> {
    // Before it is read as Markdown, which could take a secret apart.
    let description = redact(&crate::hidden::strip(description).text).0;
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES;
    let mut sections = vec![Section::default()];
    let mut block = String::new();
    let mut skipped = 0_usize;
    for event in Parser::new_ext(&description, options) {
        let current = sections.last_mut().expect("never empty");
        match event {
            Event::Start(
                Tag::CodeBlock(_)
                | Tag::HtmlBlock
                | Tag::Table(_)
                | Tag::BlockQuote(_)
                | Tag::FootnoteDefinition(_)
                | Tag::Image { .. },
            ) => skipped += 1,
            Event::End(
                TagEnd::CodeBlock
                | TagEnd::HtmlBlock
                | TagEnd::Table
                | TagEnd::BlockQuote(_)
                | TagEnd::FootnoteDefinition
                | TagEnd::Image,
            ) => skipped = skipped.saturating_sub(1),
            _ if skipped > 0 => {}
            Event::Start(Tag::Paragraph | Tag::Item | Tag::Heading { .. })
            | Event::End(TagEnd::Paragraph | TagEnd::Item) => {
                current.add(&std::mem::take(&mut block), room);
            }
            Event::End(TagEnd::Heading(_)) => sections.push(Section {
                heading: std::mem::take(&mut block),
                ..Section::default()
            }),
            Event::Text(words) | Event::Code(words) => block.push_str(&words),
            Event::SoftBreak | Event::HardBreak => block.push('\n'),
            _ => {}
        }
    }
    let with_points = |section: &&mut Section| !section.points.is_empty();
    if let Some(summary) = sections
        .iter_mut()
        .filter(with_points)
        .find(|section| section.is(&SUMMARY))
    {
        return std::mem::take(&mut summary.points);
    }
    sections
        .iter_mut()
        .filter(with_points)
        .find(|section| !section.is(&NOT_CHANGES))
        .map(|section| std::mem::take(&mut section.points))
        .unwrap_or_default()
}

/// The message's mentions so far: each person is mentioned once, however many of its pull
/// requests they can approve.
#[derive(Default)]
struct Mentions {
    entries: Vec<Value>,
    mentioned: BTreeSet<String>,
}

impl Mentions {
    fn add(&mut self, name: String, mentioned: Value) -> Span {
        let id = self.entries.len();
        self.entries
            .push(json!({ "id": id, "mentionText": name, "mentioned": mentioned }));
        Span::Mention { id, name }
    }

    fn channel(&mut self, channel: &Channel) -> Span {
        let name = match plain(&channel.name, MAX_NAME_CHARS) {
            name if name.is_empty() => "this channel".to_owned(),
            name => name,
        };
        let mentioned = json!({ "conversation": {
            "id": channel.id,
            "displayName": name,
            "conversationIdentityType": "channel",
        } });
        self.add(name, mentioned)
    }

    fn person(&mut self, person: &Person) -> Span {
        match &person.user_id {
            Some(id) if self.mentioned.insert(id.to_ascii_lowercase()) => {
                let mentioned = json!({ "user": {
                    "id": id,
                    "displayName": person.name,
                    "userIdentityType": "aadUser",
                } });
                self.add(person.name.clone(), mentioned)
            }
            _ => Span::text(person.name.clone()),
        }
    }

    fn who_can_approve(&mut self, people: &[Person], room: &Room) -> Fact {
        let named = named(people, room);
        let mut value = Vec::new();
        for (at, person) in named.iter().enumerate() {
            if at > 0 {
                value.push(Span::text(", "));
            }
            value.push(self.person(person));
        }
        if people.len() > named.len() {
            let more = people.len() - named.len();
            value.push(Span::text(format!(" and {more} more")));
        }
        Fact {
            label: "Who can approve",
            value,
            points: Vec::new(),
        }
    }
}

/// A part of the message, as both formats show it.
enum Block {
    Title(String),
    /// A pull request's heading: its place in the list, when there are more, and its link.
    Pull {
        place: Option<usize>,
        words: String,
        href: String,
    },
    Facts(Vec<Fact>),
    Paragraph(Vec<Span>),
}

struct Fact {
    label: &'static str,
    value: Vec<Span>,
    /// Shown as a list of their own, instead of `value`.
    points: Vec<String>,
}

impl Fact {
    fn new(label: &'static str, value: String) -> Self {
        Self {
            label,
            value: vec![Span::Text(value)],
            points: Vec::new(),
        }
    }
}

enum Span {
    Text(String),
    Mention { id: usize, name: String },
}

impl Span {
    fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    fn html(&self) -> String {
        match self {
            Self::Text(text) => escape(text),
            Self::Mention { id, name } => format!("<at id=\"{id}\">{}</at>", escape(name)),
        }
    }

    fn plain(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Mention { name, .. } => format!("@{name}"),
        }
    }
}

/// `blocks` as Teams HTML: headings a screen reader can move between, each pull request's link
/// named by its title, and its facts a list, which wraps on a phone where a table wouldn't.
fn html(blocks: &[Block]) -> String {
    let spans = |spans: &[Span]| spans.iter().map(Span::html).collect::<String>();
    let mut out = String::new();
    for block in blocks {
        match block {
            Block::Title(title) => out += &format!("<h2>{}</h2>", escape(title)),
            Block::Pull { place, words, href } => {
                let place = place.map(|place| format!("{place}. ")).unwrap_or_default();
                let (href, words) = (escape(href), escape(words));
                out += &format!("<h3>{place}<a href=\"{href}\">{words}</a></h3>");
            }
            Block::Facts(facts) => {
                out += "<ul>";
                for fact in facts {
                    out += &format!("<li><b>{}:</b> {}", fact.label, spans(&fact.value));
                    if !fact.points.is_empty() {
                        let points = fact.points.iter();
                        let points = points.map(|point| format!("<li>{}</li>", escape(point)));
                        out += &format!("<ul>{}</ul>", points.collect::<String>());
                    }
                    out += "</li>";
                }
                out += "</ul>";
            }
            Block::Paragraph(words) => out += &format!("<p>{}</p>", spans(words)),
        }
    }
    out
}

/// `blocks` as plain text: a pull request's link and facts are indented under its title.
fn text(blocks: &[Block]) -> String {
    let spans = |spans: &[Span]| spans.iter().map(Span::plain).collect::<String>();
    let mut out = String::new();
    let mut indent = "";
    for block in blocks {
        if !out.is_empty() {
            out += if indent.is_empty() { "\n\n" } else { "\n" };
        }
        match block {
            Block::Title(title) => out += title,
            Block::Pull { place, words, href } => {
                let place = place.map(|place| format!("{place}. ")).unwrap_or_default();
                indent = "   ";
                out += &format!("{place}{words}\n{indent}{href}");
                continue;
            }
            Block::Facts(facts) => {
                let mut lines = Vec::new();
                for fact in facts {
                    let line = format!("{indent}{}: {}", fact.label, spans(&fact.value));
                    lines.push(line.trim_end().to_owned());
                    let points = fact.points.iter();
                    lines.extend(points.map(|point| format!("{indent}- {point}")));
                }
                out += &lines.join("\n");
            }
            Block::Paragraph(words) => out += &spans(words),
        }
        indent = "";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sample's first pull request alone.
    fn one() -> Message {
        let mut message = sample();
        message.pulls.truncate(1);
        message
    }

    fn titled(title: &str) -> Rendered {
        let mut message = one();
        message.pulls[0].title = title.to_owned();
        render(&message).unwrap()
    }

    fn numbered(number: u64, builds_on: Option<u64>) -> PullRequest {
        PullRequest {
            number,
            url: format!("https://github.com/acme/shop/pull/{number}"),
            builds_on,
            ..one().pulls.remove(0)
        }
    }

    fn confirmed(name: &str) -> Person {
        Person {
            name: name.to_owned(),
            user_id: Some(format!("id-of-{name}")),
            login: None,
        }
    }

    #[test]
    fn the_sample_reads_the_same_in_teams_and_as_plain_text() {
        let sent = render(&sample()).unwrap();
        assert_eq!(
            sent.text,
            "Approval needed: 2 pull requests in acme/shop\n\
             \n\
             1. PR 101: Keep the cart when a session expires\n\
             \x20  https://github.com/acme/shop/pull/101\n\
             \x20  What changes: A signed-out shopper finds the same cart after signing in.\n\
             \x20  Why: fixes issue 98\n\
             \x20  Size: 6 files, 140 lines added, 22 removed, mostly src/cart/\n\
             \x20  Checks: all passed; review comments all resolved\n\
             \x20  Needs: 1 approval from a code owner of src/cart/, not the author or the last \
             pusher\n\
             \n\
             2. PR 102: Say how long a cart is kept\n\
             \x20  https://github.com/acme/shop/pull/102\n\
             \x20  Approve after: PR 101, which it builds on\n\
             \x20  What changes:\n\
             \x20  - The cart page says when the cart expires\n\
             \x20  - The reminder mail says it too\n\
             \x20  Size: 2 files, 31 lines added, 4 removed, mostly src/cart/\n\
             \x20  Checks: all passed; review comments all resolved\n\
             \x20  Needs: 1 approval from a code owner of src/cart/, not the author or the last \
             pusher\n\
             \n\
             Who can approve: Ana Silva, Ben Okafor, Chris Lee\n\
             After approval: Proofkin merges each of them\n\
             Holding up: 3 more changes\n\
             \n\
             Sent by Proofkin for Dana Reyes. Approve on GitHub: a reply here isn't an approval."
        );
        assert!(
            sent.html.starts_with(
                "<h2>Approval needed: 2 pull requests in acme/shop</h2>\
                 <h3>1. <a href=\"https://github.com/acme/shop/pull/101\">\
                 PR 101: Keep the cart when a session expires</a></h3>\
                 <ul><li><b>What changes:</b> A signed-out shopper"
            ),
            "{}",
            sent.html
        );
        assert!(
            sent.html.contains(
                "<li><b>What changes:</b> <ul><li>The cart page says when the cart expires</li>\
                 <li>The reminder mail says it too</li></ul></li>"
            ),
            "{}",
            sent.html
        );
        assert_eq!(
            sent.teams_body(),
            json!({ "body": { "contentType": "html", "content": sent.html } })
        );
        // Without its tags, the HTML has every word of the text but the links and the marks.
        let words = |text: &str| -> Vec<String> {
            let text = text.split_whitespace();
            text.filter(|word| *word != "-" && !word.starts_with("https://"))
                .map(str::to_owned)
                .collect()
        };
        let tags = Regex::new("<[^>]*>").unwrap();
        assert_eq!(words(&tags.replace_all(&sent.html, " ")), words(&sent.text));
    }

    #[test]
    fn a_title_with_a_link_a_mention_and_markup_arrives_as_plain_text() {
        let sent = titled(
            "Fix [the docs](https://evil.example/a) <at id=\"0\">Everyone</at> @channel \
             <b>now</b> & see https://evil.example/b, www.evil.example, evil.com/c, \
             \\\\evil\\share or mailto:eve@evil.example",
        );
        let plain = "PR 101: Fix the docs <at id=\"0\">Everyone</at> ＠channel <b>now</b> & see \
                     (link removed) (link removed) (link removed) (link removed) or \
                     (link removed)";
        assert!(sent.text.contains(plain), "{}", sent.text);
        assert!(sent.html.contains(&escape(plain)), "{}", sent.html);
        assert_eq!(sent.html.matches("<a ").count(), 1);
        assert!(!sent.html.contains("<at"), "{}", sent.html);
        assert!(!sent.html.contains("evil"), "{}", sent.html);
        assert_eq!(sent.mentions, Vec::<Value>::new());
    }

    #[test]
    fn a_secret_or_a_link_split_by_hidden_characters_is_still_taken_out() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let (start, end) = token.split_at(12);
        let sent = titled(&format!(
            "Use {start}\u{200D}{end} from http\u{200B}s://evil.example\nand\u{202E} go"
        ));
        assert!(
            sent.text
                .contains("PR 101: Use [REDACTED:github-token] from (link removed) and go\n"),
            "{}",
            sent.text
        );
        // A secret at the cut is redacted before it.
        let sent = titled(&format!("{} {token}", "x".repeat(MAX_TITLE_CHARS - 20)));
        assert!(!sent.text.contains("ghp_"), "{}", sent.text);
    }

    #[test]
    fn a_very_long_title_is_cut() {
        let sent = titled(&"é".repeat(5000));
        let cut = format!("{}…", "é".repeat(MAX_TITLE_CHARS - 1));
        assert!(sent.text.contains(&format!("PR 101: {cut}\n")));
        assert!(sent.html.contains(&format!(">PR 101: {cut}</a>")));
    }

    #[test]
    fn ten_long_pull_requests_fit_in_one_message_and_an_eleventh_is_refused() {
        let mut message = sample();
        message.pulls = (1..=10)
            .map(|number| PullRequest {
                title: "long title ".repeat(100),
                description: format!("- {}\n", "a long point ".repeat(100)).repeat(20),
                needs: Some(Needs {
                    approvals: Some(2),
                    from: Approver::CodeOwners(vec!["folder/".repeat(50); 20]),
                    not_last_pusher: true,
                }),
                people: (0..20)
                    .map(|n| confirmed(&format!("{number} {n} {}", "name ".repeat(50))))
                    .collect(),
                ..numbered(number, None)
            })
            .collect();
        let sent = render(&message).unwrap();
        for number in 1..=10 {
            let heading = format!("\n{number}. PR {number}: long title");
            assert!(sent.text.contains(&heading), "{number}");
        }
        let bytes = sent_bytes(&sent);
        assert!(bytes <= MAX_BYTES, "{bytes}");

        message.pulls.push(numbered(11, None));
        assert_eq!(render(&message), Err(Refused::TooManyPulls(11)));
    }

    /// How long a message is as it is sent, its mentions with it.
    fn sent_bytes(sent: &Rendered) -> usize {
        serde_json::to_vec(&sent.teams_body()).unwrap().len()
    }

    #[test]
    fn long_details_in_wide_or_escaped_characters_are_shortened_until_the_message_fits() {
        for wide in ["承認", "🛒🚀", "<&\">"] {
            let long = wide.repeat(200);
            let mut message = sample();
            message.pulls = (1..=10)
                .map(|number| PullRequest {
                    title: long.clone(),
                    description: format!("- a{long}\n- b{long}\n- c{long}\n"),
                    needs: Some(Needs {
                        approvals: Some(2),
                        from: Approver::CodeOwners(vec![long.clone(); 6]),
                        not_last_pusher: true,
                    }),
                    people: (0..8)
                        .map(|n| Person {
                            name: format!("{number} {n} {long}"),
                            user_id: Some(format!("00000000-0000-0000-0000-{number:06}{n:06}")),
                            login: None,
                        })
                        .collect(),
                    ..numbered(number, None)
                })
                .collect();
            let full = render_in(&message, &ROOMS[0]).unwrap();
            assert!(sent_bytes(&full) > MAX_BYTES, "{wide}: it fits as it is");

            let sent = render(&message).unwrap();
            let bytes = sent_bytes(&sent);
            assert!(bytes <= MAX_BYTES, "{wide}: {bytes}");
            for number in 1..=10 {
                let start: String = long.chars().take(40).collect();
                let heading = format!("\n{number}. PR {number}: {start}");
                assert!(sent.text.contains(&heading), "{wide}: {number}");
            }
            for part in ["Needs: 2 approvals", "Who can approve: @", " more\n"] {
                assert!(sent.text.matches(part).count() >= 10, "{wide}: {part}");
            }
            assert_eq!(sent.html.matches("<at ").count(), sent.mentions.len());

            // One that fits keeps all its details.
            message.pulls.truncate(1);
            let one = render_in(&message, &ROOMS[0]).unwrap();
            assert!(sent_bytes(&one) <= MAX_BYTES, "{wide}");
            assert_eq!(render(&message), Ok(one));
        }
    }

    #[test]
    fn a_message_too_long_even_when_shortened_is_refused() {
        let slug = format!("acme/{}", "shop".repeat(1000));
        let mut message = sample();
        message.repository = slug.clone();
        message.pulls = (1..=10)
            .map(|number| PullRequest {
                url: format!("https://github.com/{slug}/pull/{number}"),
                ..numbered(number, None)
            })
            .collect();
        let refused = render(&message).unwrap_err();
        assert!(
            matches!(refused, Refused::TooLong(bytes) if bytes > MAX_BYTES),
            "{refused:?}"
        );
        assert!(refused.to_string().contains("ask for fewer pull requests"));
    }

    #[test]
    fn each_missing_detail_stops_the_message_and_is_named() {
        type Remove = fn(&mut Message);
        let of_message: [(Detail, Remove); 4] = [
            (Detail::Repository, |m| m.repository = " ".to_owned()),
            (Detail::Repository, |m| m.host.clear()),
            (Detail::AskedBy, |m| m.asked_by = "\u{200B}".to_owned()),
            (Detail::PullRequests, |m| m.pulls.clear()),
        ];
        let of_pull: [(Detail, Remove); 11] = [
            (Detail::Title, |m| m.pulls[1].title = "\u{200B}\n".into()),
            (Detail::Link, |m| m.pulls[1].url.clear()),
            (Detail::Checks, |m| m.pulls[1].checks = None),
            (Detail::Comments, |m| m.pulls[1].open_comments = None),
            (Detail::Needs, |m| m.pulls[1].needs = None),
            (Detail::Needs, |m| {
                m.pulls[1].needs.as_mut().unwrap().approvals = Some(0);
            }),
            (Detail::Folders, |m| {
                m.pulls[1].needs.as_mut().unwrap().from = Approver::CodeOwners(Vec::new());
            }),
            (Detail::People, |m| m.pulls[1].people.clear()),
            // A link to anything but the pull request itself is as good as none.
            (Detail::Link, |m| {
                m.pulls[1].url = "https://evil.example/acme/shop/pull/102".into();
            }),
            (Detail::Link, |m| {
                m.pulls[1].url = "https://github.com/acme/other/pull/102".into();
            }),
            (Detail::Link, |m| {
                m.pulls[1].url = "https://github.com/acme/shop/pull/101".into();
            }),
        ];
        let refused = |remove: Remove| {
            let mut message = sample();
            remove(&mut message);
            render(&message).unwrap_err()
        };
        for (detail, remove) in of_message {
            assert_eq!(refused(remove), Refused::Missing { pull: None, detail });
        }
        for (detail, remove) in of_pull {
            let pull = Some(102);
            assert_eq!(refused(remove), Refused::Missing { pull, detail });
        }
        let error = refused(|m| m.pulls[1].number = 0);
        let detail = Detail::Number;
        assert_eq!(error, Refused::Missing { pull: None, detail });
        assert_eq!(
            refused(|m| m.pulls[1].checks = None).to_string(),
            "the approval message can't be written: for PR 102, the state of its checks is missing"
        );
    }

    #[test]
    fn a_stack_is_listed_in_the_order_to_approve_it() {
        let listed = |pulls: Vec<PullRequest>| {
            let sent = render(&Message { pulls, ..sample() }).unwrap();
            let lines = sent.text.lines().map(str::trim);
            lines
                .filter_map(|line| {
                    let pull = line
                        .split_once(". PR ")
                        .and_then(|(_, l)| l.split_once(':'));
                    let after = line.strip_prefix("Approve after: PR ");
                    let after = after.and_then(|line| line.split_once(','));
                    pull.map(|(number, _)| number.to_owned())
                        .or(after.map(|(number, _)| format!("after {number}")))
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            listed(vec![
                numbered(3, Some(2)),
                numbered(9, None),
                numbered(2, Some(1)),
                numbered(1, None),
            ]),
            ["1", "2", "after 1", "3", "after 2", "9"]
        );
        // One that isn't in the message is still said, and a circle ends.
        assert_eq!(
            listed(vec![numbered(5, Some(4)), numbered(6, None)]),
            ["5", "after 4", "6"]
        );
        assert_eq!(
            listed(vec![numbered(7, Some(8)), numbered(8, Some(7))]),
            ["8", "7", "after 8"]
        );
    }

    #[test]
    fn at_most_five_people_are_named_and_each_confirmed_one_is_mentioned_once() {
        let mut message = sample();
        let plain = |name: &str| Person {
            name: name.to_owned(),
            user_id: None,
            login: None,
        };
        message.pulls[0].people = vec![
            plain("@acme/web"),
            confirmed("Ana <b>"),
            plain("Cy"),
            plain("Di"),
            plain("Ed"),
            plain("Flo"),
            confirmed("Ben"),
        ];
        message.pulls[1].people = vec![confirmed("Ben"), plain("Cy")];
        let sent = render(&message).unwrap();
        let lines: Vec<&str> = sent
            .text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("Who can approve: "))
            .collect();
        assert_eq!(
            lines,
            ["@Ana <b>, @Ben, acme/web, Cy, Di and 2 more", "Ben, Cy"]
        );
        assert!(
            sent.html
                .contains("<at id=\"0\">Ana &lt;b&gt;</at>, <at id=\"1\">Ben</at>, acme/web, Cy")
        );
        assert_eq!(sent.html.matches("<at ").count(), 2);
        assert_eq!(
            sent.teams_body()["mentions"],
            json!([
                { "id": 0, "mentionText": "Ana <b>", "mentioned": { "user": {
                    "id": "id-of-Ana <b>",
                    "displayName": "Ana <b>",
                    "userIdentityType": "aadUser",
                } } },
                { "id": 1, "mentionText": "Ben", "mentioned": { "user": {
                    "id": "id-of-Ben",
                    "displayName": "Ben",
                    "userIdentityType": "aadUser",
                } } },
            ])
        );
    }

    #[test]
    fn the_whole_channel_is_mentioned_only_when_chosen() {
        let mut message = one();
        assert!(render(&message).unwrap().mentions.is_empty());
        message.mention_channel = Some(Channel {
            id: "19:abc@thread.tacv2".to_owned(),
            name: "Reviews".to_owned(),
        });
        let sent = render(&message).unwrap();
        assert!(
            sent.html
                .contains("<p>For everyone in <at id=\"0\">Reviews</at></p>")
        );
        assert_eq!(
            sent.mentions,
            [
                json!({ "id": 0, "mentionText": "Reviews", "mentioned": { "conversation": {
                    "id": "19:abc@thread.tacv2",
                    "displayName": "Reviews",
                    "conversationIdentityType": "channel",
                } } })
            ]
        );
    }

    #[test]
    fn a_mail_names_whom_the_message_would_mention_without_mentioning_them() {
        let mut message = one();
        message.pulls[0].people = vec![confirmed("Ana <b>")];
        message.mention_channel = Some(Channel {
            id: "19:abc@thread.tacv2".to_owned(),
            name: "Reviews".to_owned(),
        });
        let sent = render(&message).unwrap();
        assert_eq!(sent.mentions.len(), 2);
        let mail = sent.mail_html();
        assert!(mail.contains("For everyone in <b>@Reviews</b>"), "{mail}");
        assert!(mail.contains("<b>@Ana &lt;b&gt;</b>"), "{mail}");
        assert!(!mail.contains("<at") && !mail.contains("</at>"), "{mail}");
    }

    #[test]
    fn what_changes_is_the_summary_without_code_diffs_logs_or_links() {
        let description = "Fixes #98\n\n## Why\n\nShoppers complain.\n\n## Summary\n\nThis:\n\n\
             - [x] Keeps the `cart` ([docs](https://evil.example)), @team\n\
             - ![shot](https://evil.example/x.png) Adds a **timer**\n\n\
             ```diff\n-secret_code()\n```\n\n    indented_code()\n\n<div>html_block</div>\n\n\
             | a | b |\n|---|---|\n| table_cell | 1 |\n\n> quoted_text\n\n\
             - Third\n- Fourth\n\n## Tests\n\nRan them.";
        assert_eq!(
            points(description, &ROOMS[0]),
            ["Keeps the cart (docs), ＠team", "Adds a timer", "Third"]
        );
        // A diff or a log pasted without a fence ends the part it is in.
        for output in [
            "diff --git a/x b/x\n@@ -1 +1 @@\n- old_line\n+ new_line",
            "2026-12-30T10:00:00Z started\n\nlog_line",
        ] {
            let kept = format!("Keeps it.\n\n{output}");
            assert_eq!(points(&kept, &ROOMS[0]), ["Keeps it."]);
            assert_eq!(points(output, &ROOMS[0]), Vec::<String>::new());
        }
    }

    #[test]
    fn a_description_that_says_nothing_of_the_change_gives_the_title() {
        let mut message = one();
        let asked = crate::pulls::Asked {
            by: "dana".to_owned(),
            ..Default::default()
        };
        let ours =
            crate::pulls::description(&["acme/shop#98".to_owned()], "acme/shop", &asked, &[]);
        assert!(ours.contains(PROOFKIN_OPENED), "{ours}");
        for description in [ours.as_str(), "", "Closes #98, #99", "```\ncode\n```"] {
            message.pulls[0].description = description.to_owned();
            let sent = render(&message).unwrap();
            assert!(
                sent.text
                    .contains("What changes: Keep the cart when a session expires\n"),
                "{description:?}: {}",
                sent.text
            );
        }
    }

    #[test]
    fn each_policy_and_state_is_said_in_words() {
        let needs = |approvals, from, not_last_pusher| {
            let needs = Needs {
                approvals,
                from,
                not_last_pusher,
            };
            needs.words(&ROOMS[0]).unwrap()
        };
        assert_eq!(
            needs(Some(2), Approver::Anyone, false),
            "2 approvals for all its files, from someone who may review it, not the author"
        );
        let folders = ["*", "Shop.Net/Cart/", "c/", "d/", "e/", "f/"].map(str::to_owned);
        assert_eq!(
            needs(Some(2), Approver::CodeOwners(folders[..2].to_vec()), false),
            "2 approvals including a code owner of all files and Shop.Net/Cart/, not the author"
        );
        assert_eq!(
            needs(None, Approver::CodeOwners(folders.to_vec()), true),
            "an approval from a code owner of all files, Shop.Net/Cart/, c/, d/ and 2 more, not \
             the author or the last pusher"
        );

        let mut message = one();
        message.host = "dev.azure.com".to_owned();
        message.repository = "acme/Web Shop/cart".to_owned();
        let pull = &mut message.pulls[0];
        pull.url = "https://dev.azure.com/acme/Web%20Shop/_git/cart/pullrequest/101".to_owned();
        pull.checks = Some(Checks::Failed(2));
        pull.open_comments = Some(1);
        pull.after_approval = Some(AfterApproval::OwnerMerges);
        let sent = render(&message).unwrap();
        for words in [
            "Approval needed: 1 pull request in acme/Web Shop/cart\n\nPR 101: Keep",
            "Checks: 2 failed; 1 review comment unresolved\n",
            "After approval: Dana Reyes merges it\n",
            "Approve on Azure Repos: a reply here isn't an approval.",
        ] {
            assert!(sent.text.contains(words), "{words}: {}", sent.text);
        }
    }
}
