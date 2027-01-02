//! Proposing a repository's development lessons (#1550). The lessons the boss keeps for a
//! linked repository wait until [`PROPOSE_AT`] do, or the oldest has waited a [`WEEK`]; then
//! one pull request on a new `proofkin/lessons-…` branch adds them to the repository's
//! development skill, a line each with its evidence in the skill's `## Lessons` section, for
//! its owner to review (see [`tend_scoped`]). A skill over the margin gets a compaction
//! first ([`compaction`]). It changes nothing else. No peer approves it:
//! `.proofkin/**` is among the paths no peer approves
//! ([`crate::pulls::peer_approve::DEFAULT_NEVER_APPROVE`]). The boss follows it and merges it
//! itself once it is ready, changes only lessons and passes the lesson checks again, as the
//! repository's merge setting says ([`merge`], #2462). Merged
//! lessons reach every peer through git, as the repository's skills do: the boss keeps no other
//! copy to send.
//!
//! The owner edits or removes lines in review. Once the pull request merges, a lesson whose
//! line is there, as it was or edited, is in the skill and the boss forgets it; one whose line
//! was removed is remembered as rejected, and so is every lesson of a lessons pull request
//! closed without merging. A rejected lesson is never proposed again. While the owner has
//! lessons off for the repository ([`set_on`]), nothing is proposed or followed.
//!
//! One agent tends a repository's lessons (#4732): one that gathered from its pull requests,
//! has lessons waiting for it or has its own lessons pull request open (`Store::tends`). Any
//! other agent the repository is linked to asks neither GitHub nor a model about it. A worker
//! whose connected boss says that it tends the repository leaves its compaction to the boss
//! ([`super::left_to_boss`]), and still proposes and follows its own lessons.
//!
//! Each lessons pull request, each lesson remembered as rejected and each switch change is
//! audited, naming lessons by id, with the SHA-256 of the text it is about: never a secret, a
//! thread's text or a lesson's.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::compaction::{self, At, CompactionFailures, Matched, REVIEW, Unfollowed, Whose};
use super::merge::{self, Following, MergeMode};
use super::repair::{Answer, Repair, RepairAsk, RepairMode, Workers};
use super::takeover::{self, LeftTo, OpenedBy, drop_untended, takeover_due};
use super::{
    Account, Cited, Github, Lesson, Store, development_skill, ensure_commit, git, line, same, says,
    words,
};
use crate::audit::{AuditEntry, AuditLog, Outcome};
use crate::evidence::sha256_hex;
use crate::github::{Repo, RepoStore};
use crate::plan::conventions::{self, Conventions};
use crate::pulls::PullOutcome;
use crate::repository_skills::lf_bytes;
use crate::skills::MAX_SKILL_BYTES;
use crate::worktree::Worktree;
use crate::{Executor, Profile, Provider};

/// How many lessons waiting for a repository open a lessons pull request.
pub const PROPOSE_AT: usize = 5;
/// How long a lesson waits at most, in seconds, while fewer than [`PROPOSE_AT`] do.
pub const WEEK: u64 = 7 * 24 * 60 * 60;
/// The most lessons one lessons pull request proposes: the others wait for the next.
const MAX_PER_PULL: usize = 20;
/// The most rejected lessons remembered for a repository: the oldest go past it.
const REJECTED: usize = 1000;
/// The development skill's section lessons go in.
pub(super) const SECTION: &str = "## Lessons";
/// What a lessons pull request's branch starts with.
pub(super) const BRANCH: &str = "proofkin/lessons-";
/// How much of a lesson's words a line that doesn't cite its evidence must say to be its line
/// as the owner edited it, in percent.
const SAYS_MOST: usize = 60;

/// Why a lesson is remembered as rejected.
pub(super) const REMOVED: &str = "its line was removed in review";
const CLOSED: &str = "its pull request closed without merging";
/// Why a waiting lesson is left out of a lessons pull request, and forgotten.
const SAID: &str = "the development skill says it already";
const TWICE: &str = "an earlier lesson waiting says it";

/// Waits for `repo`'s turn to be tended: one tending of a repository at a time in this process,
/// since two would open two lessons pull requests. Other repositories don't wait: a tending can
/// take minutes, as its model does.
pub(super) async fn tending(profile: &Profile, repo: &Repo) -> tokio::sync::OwnedMutexGuard<()> {
    turn(profile, repo).lock_owned().await
}

/// [`tending`], if `repo` isn't being tended now.
pub(super) fn try_tending(
    profile: &Profile,
    repo: &Repo,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    turn(profile, repo).try_lock_owned().ok()
}

fn turn(profile: &Profile, repo: &Repo) -> Arc<tokio::sync::Mutex<()>> {
    type Turns = BTreeMap<(PathBuf, String), Weak<tokio::sync::Mutex<()>>>;
    static TURNS: std::sync::Mutex<Turns> = std::sync::Mutex::new(BTreeMap::new());
    let mut turns = TURNS.lock().unwrap();
    turns.retain(|_, turn| turn.strong_count() > 0);
    let turn = turns
        .entry((profile.dir.clone(), Store::of(repo)))
        .or_default();
    turn.upgrade().unwrap_or_else(|| {
        let new = Arc::default();
        *turn = Arc::downgrade(&new);
        new
    })
}

/// A lessons pull request the boss opened for a repository, until it merges or closes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonsPull {
    pub number: u64,
    pub url: String,
    pub branch: String,
    /// The development skill's file it changes, from the repository's top.
    pub file: String,
    /// The commit of the repository's branch it starts from.
    pub base: String,
    /// The labels requested at opening or on a base update, whose workflows must pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// When it was opened.
    pub at_unix: u64,
    /// Its lessons, in the order of their lines.
    pub lessons: Vec<Lesson>,
    /// A rewrite of existing lessons, not a batch from the queue. Always needs its owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compaction: bool,
    /// The size warning shown with the proposal, if any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub size_warning: String,
    /// The boss's last commit on its branch: its head must hold it to merge (#2462). One
    /// opened before it was kept: its base.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub commit: String,
    /// How the boss follows it to its merge (#2462).
    #[serde(default, skip_serializing_if = "Following::is_empty")]
    pub following: Following,
    /// Its repair assignment (#2816): none until it first needs one, as for those opened
    /// before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<Repair>,
    /// The lines a compaction rewrote, as its last repair round started (#4460): all that round
    /// may change. They aren't lessons of the queue, as [`lessons`](Self::lessons) are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rewritten: Vec<Lesson>,
    /// The peer that opened this compaction, which the boss took over on its word (#4732).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<OpenedBy>,
    /// The boss of this agent that took over this compaction, which this agent opened: this one
    /// only waits meanwhile (#4732).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_to: Option<LeftTo>,
    /// The boss follows this compaction since its owner asked for it (#4460): it isn't known to
    /// have opened it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_ask: bool,
}

/// A lesson its owner rejected: it is never proposed again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejected {
    #[serde(flatten)]
    pub lesson: Lesson,
    /// Why: its line was removed in review, or its pull request closed without merging.
    pub why: String,
    /// The lessons pull request it was rejected in.
    pub pull_request: String,
    pub rejected_unix: u64,
}

/// Who did what a repository's lessons' audit entry records: the boss itself, or its owner.
#[derive(Debug, Clone)]
pub struct By {
    pub name: String,
    /// Its endpoint id.
    pub id: String,
}

/// Where a lesson the boss keeps for a repository is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LessonState {
    /// Waiting for a lessons pull request.
    Waiting,
    /// In the open lessons pull request.
    InPullRequest,
    /// Its owner rejected it: it is never proposed again.
    Rejected,
}

/// A lesson the boss keeps for a repository, as its owner sees it.
#[derive(Debug, Clone, Serialize)]
pub struct Listed {
    #[serde(flatten)]
    pub lesson: Lesson,
    pub state: LessonState,
    /// The line it adds to the development skill.
    pub line: String,
    /// The lessons pull request it is in, or was rejected in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
    /// Why it was rejected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// The open lessons pull request, as its owner sees it.
#[derive(Debug, Clone, Serialize)]
pub struct OpenPull {
    pub number: u64,
    pub url: String,
    pub branch: String,
    pub file: String,
    pub at_unix: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compaction: bool,
    /// The owner can close a compaction this boss didn't check.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub can_decline: bool,
    /// The owner can have the boss follow this compaction, which it only watches, from its
    /// branch's head (#4460): the boss recorded that it pushed the branch. So can they one left
    /// to a boss that they no longer mark as their own (#4732).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub can_follow: bool,
    /// Why the boss only watches this open compaction instead of following it (#4460): none
    /// while it follows it, or has yet to look at a branch of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unfollowed: Option<Unfollowed>,
    /// This compaction's branch is this boss's own: it recorded that it pushed it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_branch: bool,
    /// The name of the peer that says it opened this compaction, which the boss took over on
    /// that word alone (#4732): that peer chose it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<String>,
    /// Why the boss doesn't merge it yet, or leaves it to its owner (#2462).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    /// Who holds it: the boss doesn't merge it until they release it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    /// The boss asks its owner to approve its merge, and they haven't yet.
    pub asking: bool,
    /// The commit whose merge the boss asks its owner to approve, while it asks: their
    /// approval names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    /// The commit whose merge its owner approved (#3995), as soon as they do, while the boss
    /// knows its branch is still there: that merge needs no other approval.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved: Option<String>,
    /// Its repair assignment (#2816), if it has had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair: Option<Repair>,
    /// The boss found it needs a repair when it last looked (#2889): its checks failed or a
    /// review asks for changes, at the head GitHub checked. A round may run on it already.
    pub repair_needed: bool,
    /// That repair waits for its owner to choose a worker for a round (#3995): none of their
    /// own can run it, and another can once they confirm it. `waiting` names one.
    pub waits_for_worker: bool,
}

/// What the boss keeps of a linked repository's development lessons, for its owner.
#[derive(Debug, Clone, Serialize)]
pub struct Listing {
    /// The repository, `owner/name`.
    pub repository: String,
    /// Development lessons are on for it (the default).
    pub on: bool,
    /// Who merges its lessons pull requests (#2462): `ask` by default.
    pub merge: MergeMode,
    /// Whether the boss starts its lessons pull requests' repairs by itself (#2889):
    /// `automatic` by default.
    pub repairs: RepairMode,
    /// Its clone keeps skills in `.proofkin/skills/`: lessons need its development skill.
    pub skills: bool,
    /// Its open lessons pull request, if it has one.
    pub pull_request: Option<OpenPull>,
    /// The attempts to make room in its development skill that failed in a row (#4732): none
    /// while lessons are off, a lessons pull request is open or this agent's boss makes the
    /// room.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction_failures: Option<CompactionFailures>,
    /// Its lessons with their evidence: those waiting, oldest first; those in the open
    /// lessons pull request; then those rejected, newest first.
    pub lessons: Vec<Listed>,
}

impl Store {
    /// Remembers `rejected` as rejected: the oldest go past [`REJECTED`].
    pub(super) fn reject(&mut self, rejected: impl IntoIterator<Item = Rejected>) {
        self.rejected.extend(rejected);
        let over = self.rejected.len().saturating_sub(REJECTED);
        self.rejected.drain(..over);
    }
}

/// Whether development lessons are on for linked repository `repo` of `profile`: they are,
/// unless its owner turned them off.
pub fn is_on(profile: &Profile, repo: &Repo) -> Result<bool> {
    Ok(!Store::read(&profile.dir, repo)?.off)
}

/// Turns development lessons for linked repository `repo` on or off, as `by` asked from
/// `from` (the command line, the web UI), and audits it: whether it changed.
pub fn set_on(profile: &Profile, repo: &Repo, on: bool, by: &By, from: &str) -> Result<bool> {
    let changed = Store::update(&profile.dir, repo, |store| {
        let changed = store.off == on;
        store.off = !on;
        // Off, its peers no longer hear that the boss follows it, once its look and its repair
        // round ended, and the one that opened it goes on with it: on again, that one has to
        // leave it again first.
        let peer = store.pull.as_mut().and_then(|pull| pull.opened_by.as_mut());
        if changed && let Some(peer) = peer {
            peer.again();
        }
        changed
    })?;
    if changed {
        let what = if on { "on" } else { "off" };
        audit(
            profile,
            repo,
            by,
            "",
            format!(
                "development lessons of {} turned {what} by {} from {from}",
                repo.slug, by.name
            ),
        );
    }
    Ok(changed)
}

/// What the boss keeps of linked repository `repo`'s development lessons (see [`Listing`]).
pub fn listing(profile: &Profile, repo: &Repo) -> Result<Listing> {
    listing_at(profile, repo, crate::runs::unix_now())
}

fn listing_at(profile: &Profile, repo: &Repo, now: u64) -> Result<Listing> {
    let store = Store::read(&profile.dir, repo)?;
    let listed = |lesson: &Lesson, state, pull_request: Option<&str>, why: Option<&str>| Listed {
        lesson: lesson.clone(),
        state,
        line: line_of(lesson),
        pull_request: pull_request.map(str::to_owned),
        why: why.map(str::to_owned),
    };
    let mut lessons: Vec<Listed> = store
        .lessons
        .iter()
        .map(|lesson| listed(lesson, LessonState::Waiting, None, None))
        .collect();
    if let Some(pull) = &store.pull {
        lessons.extend(
            pull.lessons
                .iter()
                .map(|lesson| listed(lesson, LessonState::InPullRequest, Some(&pull.url), None)),
        );
    }
    lessons.extend(store.rejected.iter().rev().map(|gone| {
        listed(
            &gone.lesson,
            LessonState::Rejected,
            Some(&gone.pull_request),
            Some(&gone.why),
        )
    }));
    Ok(Listing {
        repository: repo.slug.clone(),
        on: !store.off,
        merge: store.merge,
        repairs: store.repairs,
        skills: keeps_skills(&repo.path),
        compaction_failures: (!store.off
            && store.pull.is_none()
            && !super::left_to_boss(profile, repo))
        .then(|| store.compaction.failures())
        .flatten(),
        pull_request: store.pull.as_ref().map(|pull| {
            let following = &pull.following;
            let asking = following.asking.is_some() && following.approved != following.asking;
            let foreign = pull.foreign_compaction();
            let own_branch = pull.compaction
                && pull.opened_by.is_none()
                && (!foreign || store.compaction.not_own(&pull.branch).is_none());
            let unfollowed = (foreign && !following.merged)
                .then(|| store.compaction.unfollowed(pull))
                .flatten();
            OpenPull {
                number: pull.number,
                url: pull.url.clone(),
                branch: pull.branch.clone(),
                file: pull.file.clone(),
                at_unix: pull.at_unix,
                compaction: pull.compaction,
                can_decline: !store.off && foreign,
                can_follow: !store.off
                    && !following.merged
                    && (foreign && own_branch || pull.left_to_disowned()),
                unfollowed,
                own_branch,
                opened_by: pull.opened_by.as_ref().map(|peer| peer.name.clone()),
                waiting: Some(if foreign {
                    pull.foreign_notice(unfollowed, now)
                } else if pull.compaction {
                    format!("Compaction: {}{}", following.reason(), pull.size_warning)
                } else {
                    following.reason() + &pull.size_warning
                }),
                held: following.held.clone(),
                asking,
                asked: following.asking.clone().filter(|_| asking),
                // The boss doesn't merge a compaction that needs a repair, approved or not.
                approved: following
                    .approved_head()
                    .filter(|_| !pull.compaction || !following.needs_repair())
                    .map(str::to_owned),
                repair: pull.repair.clone(),
                repair_needed: following.needs_repair(),
                // The setting may have changed since the boss last looked.
                waits_for_worker: store.repairs.is_automatic() && following.waits_for_worker(),
            }
        }),
        lessons,
    })
}

/// Whether the clone at `root` keeps skills in `.proofkin/skills/`: folders, not links.
fn keeps_skills(root: &Path) -> bool {
    let mut dir = root.to_path_buf();
    crate::repository_skills::DIR.split('/').all(|part| {
        dir.push(part);
        std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir())
    })
}

/// The line `lesson` adds to the development skill's Lessons section: its text, with its
/// link, image and HTML syntax in code spans ([`spanned`]), then its evidence, each piece its
/// pull request, round and commit.
pub fn line_of(lesson: &Lesson) -> String {
    let evidence: Vec<String> = lesson.evidence.iter().map(piece).collect();
    let text = spanned(&lesson.text).unwrap_or_else(|_| lesson.text.clone());
    lesson_line(&text, &evidence.join(", "))
}

/// A lesson's line in the skill: its `text`, then its `evidence`.
pub(super) fn lesson_line(text: &str, evidence: &str) -> String {
    format!("- {text} (evidence: {evidence})")
}

/// Lesson `text` as its line renders it in the skill: plain text and code spans only (#2810).
/// The link, image and HTML syntax it has outside code spans (`[…](…)`, `![…](…)`,
/// `[…][…]`, a `[…]` the rest of the skill may define, a `[label]:` that starts a line, `<tag>`,
/// `<address@host>`) goes in code spans, each with a fence of more backticks than any run in
/// `text` and taking in the backticks and code spans right beside it, which would otherwise run
/// into its fence. Text without such syntax, and the code spans it has, stay as they are.
/// [`LIVE`] when it can't be put in a code span safely, or its line would still render a link,
/// an image, HTML or a link reference definition.
pub(super) fn spanned(text: &str) -> Result<String, &'static str> {
    let ranges = live(text);
    if ranges.is_empty() {
        return if renders_plain(text) {
            Ok(text.to_owned())
        } else {
            Err(LIVE)
        };
    }
    let bytes = text.as_bytes();
    let longest = (0..bytes.len()).map(|at| run(bytes, at)).max();
    let mut out = String::with_capacity(text.len() + 8 * ranges.len());
    let mut at = 0;
    for (start, end) in ranges {
        let quoted = &text[start..end];
        if quoted.contains(['\n', '\r']) {
            return Err(LIVE);
        }
        out.push_str(&text[at..start]);
        out += &crate::outbound::code_span(quoted, longest.unwrap_or(0));
        at = end;
    }
    out.push_str(&text[at..]);
    // What it renders as again: nothing live is left outside a code span.
    if live(&out).is_empty() && renders_plain(&out) {
        Ok(out)
    } else {
        Err(LIVE)
    }
}

/// Whether `text`, written as a lesson's line, renders no link, image, HTML or link reference
/// definition, even with a reference the rest of the skill defines, and leaves its evidence
/// plain text after it: a definition would take the evidence as its title, and make `[label]`
/// a link anywhere in the skill.
fn renders_plain(text: &str) -> bool {
    use pulldown_cmark::{Event, Tag};
    const EVIDENCE: &str = "#1 ci-1 abcdef123456";
    let line = lesson_line(text, EVIDENCE);
    let mut parser = resolving(&line);
    let mut plain = String::new();
    for event in parser.by_ref() {
        match event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. })
            | Event::Html(_)
            | Event::InlineHtml(_) => return false,
            Event::Text(said) => plain.push_str(&said),
            _ => {}
        }
    }
    parser.reference_definitions().iter().next().is_none()
        && plain.ends_with(&format!("(evidence: {EVIDENCE})"))
}

/// Whether `markdown` renders a link or an image, or defines a link reference, even with a
/// reference the rest of the skill defines.
pub(super) fn renders_link(markdown: &str) -> bool {
    use pulldown_cmark::{Event, Tag};
    let mut parser = resolving(markdown);
    let linked = parser
        .by_ref()
        .any(|event| matches!(event, Event::Start(Tag::Link { .. } | Tag::Image { .. })));
    linked || parser.reference_definitions().iter().next().is_some()
}

/// A CommonMark parser of `markdown` that takes each reference it doesn't define as a link,
/// since the rest of the skill it goes in may define it.
fn resolving<'a>(
    markdown: &'a str,
) -> pulldown_cmark::Parser<'a, impl pulldown_cmark::BrokenLinkCallback<'a>> {
    use pulldown_cmark::{BrokenLink, CowStr, Options, Parser};
    let defined = |_: BrokenLink<'a>| Some((CowStr::Borrowed(""), CowStr::Borrowed("")));
    Parser::new_with_broken_link_callback(markdown, Options::empty(), Some(defined))
}

/// `line`, a line of Markdown, without its code spans: each a space instead.
pub(super) fn outside_code(line: &str) -> String {
    let (spans, _) = code_spans(line.as_bytes());
    let mut out = String::with_capacity(line.len());
    let mut at = 0;
    for (start, end) in spans {
        out.push_str(&line[at..start]);
        out.push(' ');
        at = end;
    }
    out.push_str(&line[at..]);
    out
}

/// An email autolink, `<address@host>`, as CommonMark reads it, from where it starts.
static EMAIL_AUTOLINK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    let label = "[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?";
    regex::Regex::new(&format!(
        r"^<[a-zA-Z0-9.!#$%&'*+/=?^_`{{|}}~-]+@{label}(?:\.{label})*>"
    ))
    .expect("the email autolink pattern compiles")
});

/// Why a lesson whose text quotes link, image or HTML syntax that can't be put in a code span
/// is refused.
pub(super) const LIVE: &str =
    "it quotes link, image or HTML syntax that can't be put in a code span safely";

/// The byte ranges of `text` that hold link, image or HTML syntax outside its code spans, as
/// CommonMark reads them, each widened over the code spans, backticks and backslashes right
/// beside it: in order, none overlapping or touching.
fn live(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let (spans, escaped) = code_spans(bytes);
    let prose = |at: usize| !escaped[at] && !spans.iter().any(|&(s, e)| (s..e).contains(&at));
    let word_end = |at: usize| {
        (at..bytes.len())
            .find(|&end| bytes[end].is_ascii_whitespace())
            .unwrap_or(bytes.len())
    };
    let mut found = Vec::new();
    for at in (0..bytes.len()).filter(|&at| prose(at)) {
        match bytes[at] {
            // A tag, a comment or an autolink, a URI's or an email address's: up to the first
            // `>`, which ends it in a code span too.
            b'<' if bytes
                .get(at + 1)
                .is_some_and(|&next| next.is_ascii_alphabetic() || b"/!?".contains(&next))
                || EMAIL_AUTOLINK.is_match(&text[at..]) =>
            {
                let end = (at + 1..bytes.len()).find(|&end| bytes[end] == b'>');
                found.push((at, end.map_or_else(|| word_end(at), |end| end + 1)));
            }
            // A link or an image, inline (`[…](…)`), by reference (`[…][…]`), or by a `[…]`
            // the rest of the skill may define: from its `[` (and `!`) to the `)` or `]` that
            // closes the `(` or `[` after it, or to its `]`. A link reference definition,
            // `[label]:` where a line starts, takes in its `:`: it would make `[label]` a link
            // anywhere in the skill, and take the evidence as its title.
            b']' => {
                let opened = opening(bytes, at, &prose);
                let mut start = opened.unwrap_or(at);
                if start > 0 && bytes[start - 1] == b'!' && prose(start - 1) {
                    start -= 1;
                }
                let end = match bytes.get(at + 1) {
                    Some(&open @ (b'(' | b'[')) => {
                        let close = if open == b'(' { b')' } else { b']' };
                        let end = closing(bytes, at + 1, (open, close), &prose);
                        end.map_or_else(|| word_end(at), |end| end + 1)
                    }
                    Some(b':') if opened.is_some_and(|s| starts_line(bytes, s)) => at + 2,
                    // A label needs more than blanks to be a reference.
                    _ if opened.is_some_and(|s| {
                        bytes[s + 1..at].iter().any(|b| !b.is_ascii_whitespace())
                    }) =>
                    {
                        at + 1
                    }
                    _ => continue,
                };
                found.push((start, end));
            }
            _ => {}
        }
    }
    found.sort_unstable();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (mut start, mut end) in found {
        loop {
            let (was_start, was_end) = (start, end);
            for &(s, e) in &spans {
                if s <= end && e >= start {
                    start = start.min(s);
                    end = end.max(e);
                }
            }
            if start > 0 && matches!(bytes[start - 1], b'`' | b'\\') {
                start -= 1;
            }
            if bytes.get(end) == Some(&b'`') {
                end += 1;
            }
            if (start, end) == (was_start, was_end) {
                break;
            }
        }
        match ranges.last_mut() {
            Some(last) if start <= last.1 => {
                last.0 = last.0.min(start);
                last.1 = last.1.max(end);
            }
            _ => ranges.push((start, end)),
        }
    }
    ranges
}

/// The `[` in `bytes`' prose that the `]` at `at` closes, if one does.
fn opening(bytes: &[u8], at: usize, prose: &impl Fn(usize) -> bool) -> Option<usize> {
    let mut depth = 0usize;
    for i in (0..at).rev().filter(|&i| prose(i)) {
        match bytes[i] {
            b']' => depth += 1,
            b'[' if depth == 0 => return Some(i),
            b'[' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The closing byte of `pair` in `bytes`' prose that closes its opening one at `at`, if one
/// does.
fn closing(
    bytes: &[u8],
    at: usize,
    (open, close): (u8, u8),
    prose: &impl Fn(usize) -> bool,
) -> Option<usize> {
    let mut depth = 0usize;
    for i in (at..bytes.len()).filter(|&i| prose(i)) {
        match bytes[i] {
            b if b == open => depth += 1,
            b if b == close && depth <= 1 => return Some(i),
            b if b == close => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Whether only blanks and list or block quote markers come before `at` on its line of
/// `bytes`, so that a `[` there can start a link reference definition.
fn starts_line(bytes: &[u8], at: usize) -> bool {
    bytes[..at]
        .iter()
        .rev()
        .take_while(|&&b| b != b'\n' && b != b'\r')
        .all(|&b| b.is_ascii_digit() || b" \t>-*+.)".contains(&b))
}

/// The code spans of `bytes`, a line of Markdown, as CommonMark finds them: each a run of
/// backticks to the next run as long; and which bytes a backslash outside them escapes.
fn code_spans(bytes: &[u8]) -> (Vec<(usize, usize)>, Vec<bool>) {
    let mut spans = Vec::new();
    let mut escaped = vec![false; bytes.len()];
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' if bytes.get(at + 1).is_some_and(u8::is_ascii_punctuation) => {
                escaped[at + 1] = true;
                at += 2;
            }
            b'`' => {
                let n = run(bytes, at);
                let close = (at + n..bytes.len())
                    .find(|&i| bytes[i - 1] != b'`' && run(bytes, i) == n)
                    .map(|close| close + n);
                if let Some(close) = close {
                    spans.push((at, close));
                }
                at = close.unwrap_or(at + n);
            }
            _ => at += 1,
        }
    }
    (spans, escaped)
}

/// How many backticks `bytes` has in a row from `at`.
fn run(bytes: &[u8], at: usize) -> usize {
    bytes[at..].iter().take_while(|&&b| b == b'`').count()
}

/// A piece of evidence as a lesson's line cites it: `#12 ci-1 c1c1c1c1c1c1`.
fn piece(cited: &Cited) -> String {
    let mut piece = format!("#{} {}", cited.pull_request, cited.round);
    if !cited.commit.is_empty() {
        piece.push(' ');
        piece.push_str(cited.commit.get(..12).unwrap_or(&cited.commit));
    }
    piece
}

/// What a skill's `line` says as a lesson: without its bullet, and without the evidence a
/// lesson's line ends with.
pub(super) fn lesson_said(line: &str) -> &str {
    let line = line.trim();
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line);
    match line.rfind(" (evidence: ") {
        Some(at) if line.ends_with(')') => line[..at].trim_end(),
        _ => line,
    }
}

/// Whether this agent tends linked repository `repo` and, at `now`, has a lessons pull request
/// open, lessons due or a possible compaction: tending it may ask GitHub something.
fn pending(profile: &Profile, repo: &Repo, now: u64) -> bool {
    scheduled(profile, repo, now).is_ok_and(|(pull, draft)| pull.is_some() || draft)
}

/// What the web UI follows, and whether its draft clock has work to do.
pub(crate) fn scheduled(
    profile: &Profile,
    repo: &Repo,
    now: u64,
) -> Result<(Option<LessonsPull>, bool)> {
    let store = Store::read(&profile.dir, repo)?;
    if !store.tends() {
        return Ok((None, false));
    }
    let draft = store.pull.is_none() && store.draft_due(profile, repo, now);
    Ok((store.pull, draft))
}

/// Whether one of the repositories linked to `profile` (`repos`) is [`pending`] at `now`.
pub(super) fn pending_in(profile: &Profile, repos: &RepoStore, now: u64) -> bool {
    repos.repos.iter().any(|repo| pending(profile, repo, now))
}

/// Whether the lessons `waiting` are due to be proposed at `now`: [`PROPOSE_AT`] of them, or
/// one that has waited a [`WEEK`].
fn due(waiting: &[Lesson], now: u64) -> bool {
    waiting.len() >= PROPOSE_AT
        || waiting
            .iter()
            .any(|lesson| now.saturating_sub(lesson.at_unix) >= WEEK)
}

impl Store {
    /// Whether this agent tends the repository's lessons, from what it keeps itself (#4732): it
    /// gathered from a pull request there, has a lesson waiting or a pull request of its own
    /// open. What it gathered counts for good, though it kept no lesson of it or all of them
    /// merged: nothing else says later that lessons come from this agent.
    pub(super) fn tends(&self) -> bool {
        !self.off
            && (!self.gathered.is_empty()
                || !self.lessons.is_empty()
                || self.compaction.is_opening()
                || (self.pull.as_ref()).is_some_and(|pull| self.compaction.owns(pull)))
    }

    fn draft_due(&self, profile: &Profile, repo: &Repo, now: u64) -> bool {
        if !self.tends() {
            return false;
        }
        let compacts = !super::left_to_boss(profile, repo);
        // Looking for a lost pull request isn't another attempt: it doesn't wait. Nor is looking
        // whether the skill that couldn't be compacted has changed.
        if self.compaction.is_opening() || (compacts && self.compaction.look_due(now)) {
            return true;
        }
        // Only the next compaction waits out the failed ones, not the lessons that still fit.
        due(&self.lessons, now)
            || (self.compaction.flush_after.is_some() && !self.lessons.is_empty())
            || (compacts && now >= self.compaction.retry_at && self.compaction.due(repo, now))
    }
}

/// Tends the development lessons of each repository linked to `profile` (see [`tend_scoped`]) with
/// its GitHub account, as `by`, with its agent's peers as the
/// `workers` that repair lessons pull requests (see [`super::repair`]). Nothing is asked of
/// GitHub unless a repository this agent tends has a lessons pull request open or a draft due.
/// What happened goes to `notice`, and what went wrong to `failed`.
pub async fn tend_all(
    profile: &Profile,
    by: &By,
    workers: Option<&dyn Workers>,
    notice: impl Fn(String) + Sync,
    failed: impl Fn(String) + Sync,
) {
    let now = crate::runs::unix_now();
    let Ok(repos) = RepoStore::load(&profile.repos_path()) else {
        return;
    };
    for repo in &repos.repos {
        if let Some(Err(error)) = workers.map(|workers| drop_untended(profile, repo, workers)) {
            failed(format!(
                "{}: couldn't drop a lessons compaction it doesn't follow: {}",
                repo.slug,
                line(&format!("{error:#}"))
            ));
        }
    }
    if !pending_in(profile, &repos, now)
        && !(repos.repos.iter()).any(|repo| says_so(profile, repo, workers))
    {
        return;
    }
    let account = match profile.github() {
        Ok(creds) => creds.with_token().await,
        Err(error) => Err(error),
    };
    match account {
        Ok(creds) => {
            let github = Account::new(creds);
            tend_each(None, &github, workers, profile, by, now, &notice, &failed).await
        }
        Err(error) => failed(format!(
            "Couldn't tend development lessons: {}",
            line(&format!("{error:#}"))
        )),
    }
}

/// Tends the development lessons of each repository linked to `profile` that is [`pending`]
/// at `now` (see [`tend_scoped`]), asking GitHub with `github`, as `by`, with `workers` for repairs:
/// what happened goes to `notice`, and what went wrong to `failed`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn tend_each(
    executor: Option<&dyn Executor>,
    github: &dyn Github,
    workers: Option<&dyn Workers>,
    profile: &Profile,
    by: &By,
    now: u64,
    notice: &(dyn Fn(String) + Sync),
    failed: &(dyn Fn(String) + Sync),
) {
    let repos = match RepoStore::load(&profile.repos_path()) {
        Ok(repos) => repos,
        Err(error) => {
            failed(format!(
                "Couldn't tend development lessons: {}",
                line(&format!("{error:#}"))
            ));
            return;
        }
    };
    for repo in &repos.repos {
        let scope = if pending(profile, repo, now) {
            Tend::All(executor)
        } else if says_so(profile, repo, workers) {
            Tend::Named
        } else {
            continue;
        };
        match tend_scoped(github, workers, profile, repo, by, scope, now).await {
            Ok((said, _)) => said.into_iter().for_each(notice),
            Err(error) => failed(format!(
                "{}: couldn't tend its development lessons: {}",
                repo.slug,
                line(&format!("{error:#}"))
            )),
        }
    }
}

/// Whether what the peers of `workers` say of `repo`'s compaction changes what this agent does
/// with it ([`takeover_due`]).
fn says_so(profile: &Profile, repo: &Repo, workers: Option<&dyn Workers>) -> bool {
    workers
        .is_some_and(|workers| takeover_due(profile, repo, workers).is_ok_and(|due| due.is_some()))
}

#[cfg(test)]
pub(crate) async fn tend(
    github: &dyn Github,
    workers: Option<&dyn Workers>,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    now: u64,
) -> Result<Vec<String>> {
    Ok(
        tend_scoped(github, workers, profile, repo, by, Tend::All(None), now)
            .await?
            .0,
    )
}

/// [`tend`], merging its lessons pull request as `mode` says, with no workers to repair it.
#[cfg(test)]
pub(super) async fn tend_as(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    mode: MergeMode,
    now: u64,
) -> Result<Vec<String>> {
    tend_with(github, None, profile, repo, by, mode, now).await
}

/// [`tend`], merging its lessons pull request as `mode` says, with `workers` to repair it.
#[cfg(test)]
pub(super) async fn tend_with(
    github: &dyn Github,
    workers: Option<&dyn Workers>,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    mode: MergeMode,
    now: u64,
) -> Result<Vec<String>> {
    Ok(
        tend_scoped(github, workers, profile, repo, by, Tend::As(mode), now)
            .await?
            .0,
    )
}

/// Only a full tend (after a plan) can both close one pull and propose the next.
pub(super) enum Tend<'a> {
    All(Option<&'a dyn Executor>),
    #[cfg(test)]
    As(MergeMode),
    Draft,
    Pull(u64),
    /// A compaction its owner's own peer says it opened (#4732), which counts though this agent
    /// doesn't tend the repository. It proposes nothing.
    Named,
    Repair(u64, &'a RepairAsk),
}

/// GitHub, with the account that linked repository `repo` uses.
async fn github_of(profile: &Profile, repo: &Repo) -> Result<Arc<dyn Github>> {
    #[cfg(test)]
    if let Some(github) = tests::stand_in(profile) {
        return Ok(github);
    }
    let cli = crate::repo_account::Cli::gh();
    let creds = crate::repo_account::github_for(profile, &repo.host, &repo.slug, &cli).await?;
    Ok(Arc::new(Account::new(creds)))
}

/// The UI's two independent clocks: check just this pull, or propose due lessons.
pub(crate) async fn tend_scheduled(
    profile: &Profile,
    repo: &Repo,
    by: &By,
    workers: &dyn Workers,
    number: Option<u64>,
) -> Result<Vec<String>> {
    // Before its GitHub account is looked up, which can ask GitHub.
    if !Store::read(&profile.dir, repo)?.tends() {
        return Ok(Vec::new());
    }
    let scope = number.map_or(Tend::Draft, Tend::Pull);
    tend_linked(profile, repo, by, workers, scope).await
}

/// Follows what the peers of `workers` say of `repo`'s compaction, once [`takeover_due`] says
/// that it changes something.
pub(crate) async fn tend_named(
    profile: &Profile,
    repo: &Repo,
    by: &By,
    workers: &dyn Workers,
) -> Result<Vec<String>> {
    tend_linked(profile, repo, by, workers, Tend::Named).await
}

async fn tend_linked(
    profile: &Profile,
    repo: &Repo,
    by: &By,
    workers: &dyn Workers,
    scope: Tend<'_>,
) -> Result<Vec<String>> {
    // The owner may have unlinked or replaced the folder since the timer was set.
    if !RepoStore::load(&profile.repos_path())?.repos.contains(repo) {
        return Ok(Vec::new());
    }
    let github = github_of(profile, repo).await?;
    let (said, _) = tend_scoped(
        &*github,
        Some(workers),
        profile,
        repo,
        by,
        scope,
        crate::runs::unix_now(),
    )
    .await?;
    Ok(said)
}

/// Tends linked repository `repo`'s development lessons at `now` (Unix seconds), as `by`:
/// follows its open lessons pull request, merging it once it is ready as the repository's
/// merge setting lets the boss (see [`merge::follow`]), until GitHub says it merged or closed
/// (see [`followed`]); then proposes a compaction or the waiting lessons if due. Only one
/// pull request is open at a time. Nothing happens while lessons are off for the repository, or
/// this agent doesn't tend it ([`Store::tends`]), unless its owner asks for a repair.
pub(super) async fn tend_scoped(
    github: &dyn Github,
    workers: Option<&dyn Workers>,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    scope: Tend<'_>,
    now: u64,
) -> Result<(Vec<String>, Option<Answer>)> {
    let _one = tending(profile, repo).await;
    let store = Store::read(&profile.dir, repo)?;
    // Checked once no other tending runs: one may have followed the pull request it asks about
    // to its end, or opened another, meanwhile.
    let (mode, asked) = match scope {
        #[cfg(test)]
        Tend::As(mode) => (mode, None),
        Tend::Draft if store.pull.is_some() => return Ok((Vec::new(), None)),
        Tend::Pull(number) if store.pull.as_ref().is_none_or(|pull| pull.number != number) => {
            return Ok((Vec::new(), None));
        }
        Tend::Named if store.off => {
            takeover::end_round(profile, repo, true, &store, workers, now)?;
            return Ok((Vec::new(), None));
        }
        Tend::All(_) | Tend::Draft | Tend::Pull(_) | Tend::Named => (store.merge, None),
        Tend::Repair(number, ask) => (store.merge, Some((number, ask))),
    };
    if let Some((number, _)) = asked {
        let why = if store.off {
            Some(format!("development lessons are off for {}", repo.slug))
        } else if store.pull.as_ref().is_none_or(|pull| pull.number != number) {
            Some(format!(
                "#{number} isn't {}'s open lessons pull request",
                repo.slug
            ))
        } else {
            None
        };
        if let Some(why) = why {
            return Ok((Vec::new(), Some(refused(why))));
        }
    }
    if asked.is_none() && !matches!(scope, Tend::Named) && !store.tends() {
        return Ok((Vec::new(), None));
    }
    let store = match workers {
        Some(workers) if store.pull.is_none() => {
            takeover::find(github, workers, profile, repo).await?;
            Store::read(&profile.dir, repo)?
        }
        _ => store,
    };
    let mut said = Vec::new();
    let mut answer = None;
    if let Some(pull) = &store.pull {
        let (mut outcome, retargeted) = match look(github, profile, repo, pull).await? {
            Look::At(outcome, retargeted) => (outcome, retargeted),
            Look::Retargeted(why) => {
                let answer = asked.map(|_| refused(why.clone()));
                return Ok((vec![why], answer));
            }
        };
        if matches!(outcome, PullOutcome::Open(_)) {
            let named = match workers {
                Some(workers) => {
                    let (told, named) =
                        takeover::heed(github, workers, profile, repo, by, pull).await?;
                    said.extend(told);
                    named
                }
                None => false,
            };
            let foreign = super::open_pull(profile, repo)?
                .filter(|open| open.number == pull.number && open.foreign_compaction());
            if !named
                && let Some(open) = foreign
                && let Matched::Followed(notice) =
                    compaction::match_back(github, profile, repo, &open).await?
            {
                said.push(notice);
            }
            let follows = merge::follow(
                github,
                workers,
                profile,
                repo,
                by,
                mode,
                asked.map(|(_, ask)| ask),
                retargeted,
                now,
            )
            .await?;
            said.extend(follows.said);
            answer = follows.answer;
            if !follows.merged {
                // Still open, or closed or reopened by the boss: the next tending goes on.
                return Ok((said, answer));
            }
            outcome = crate::pulls::pull_outcome(github.api(), &repo.slug, pull.number).await?;
        }
        if !matches!(outcome, PullOutcome::Open(_)) && asked.is_some() {
            // Merged or closed: the next tending follows it up and proposes what waits.
            let answer = answer.or_else(|| {
                Some(refused(format!(
                    "#{} of {} is no longer open",
                    pull.number, repo.slug
                )))
            });
            return Ok((said, answer));
        }
        let merged = match outcome {
            PullOutcome::Open(_) => return Ok((said, answer)),
            PullOutcome::Merged(commit) => Some(commit),
            PullOutcome::Closed(at) if pull.compaction => {
                said.extend(declined(profile, repo, pull, at.unwrap_or(now))?);
                return Ok((said, answer));
            }
            PullOutcome::Closed(_) => None,
        };
        // The pull request as the boss followed it to its merge: its lessons now.
        let as_followed = || {
            let open = Store::read(&profile.dir, repo)?.pull;
            let open = open.filter(|open| open.number == pull.number);
            anyhow::Ok(open.unwrap_or_else(|| pull.clone()))
        };
        let mut pull = as_followed()?;
        if let Some(shrinking) = &pull.following.shrinking
            && merge::has_pushed(github, repo, pull.number, &shrinking.commit).await?
        {
            // The reply to that push was lost: the lessons it dropped aren't rejected.
            said.extend(merge::shrunk(profile, repo, by, &pull, shrinking, now)?);
            pull = as_followed()?;
        }
        super::repair::closed(&pull, workers);
        let makes_way = (pull.following.oversize.as_ref()).is_some_and(|o| o.close_asked());
        said.extend(if merged.is_none() && makes_way {
            // The boss closed it, though GitHub's reply was lost.
            let base = github.fetch(repo).await?;
            let text = file_at(&repo.path, &base, &pull.file).await?;
            merge::made_way(profile, repo, by, pull.number, &text, now)?
        } else {
            followed(github, profile, repo, by, &pull, merged.as_deref(), now).await?
        });
    }
    let executor = match scope {
        Tend::Pull(_) | Tend::Named | Tend::Repair(..) => return Ok((said, answer)),
        Tend::All(executor) => executor,
        Tend::Draft => None,
        #[cfg(test)]
        Tend::As(_) => None,
    };
    said.extend(propose(executor, github, profile, repo, by, now).await?);
    Ok((said, answer))
}

/// Its owner's ask for a repair round refused, because of `why`.
fn refused(why: String) -> Answer {
    Answer::Refused {
        why,
        confirm: false,
    }
}

/// Runs one repair round of linked repository `repo`'s open lessons pull request `number` now,
/// as its owner `owner` asked from `from` (#2889, see [`super::repair`]), with the boss's
/// GitHub account, as `boss`, and `workers`: the boss follows it first, as at a scheduled look,
/// and the round starts only while it needs a repair and none runs. What the boss said, and
/// what became of the ask; a round that starts is audited.
#[allow(clippy::too_many_arguments)]
pub async fn repair_now(
    profile: &Profile,
    boss: &By,
    workers: &dyn Workers,
    repo: &Repo,
    number: u64,
    asked: &RepairAsk,
    owner: &By,
    from: &str,
) -> Result<(Vec<String>, Answer)> {
    let github = Account::new(profile.github()?);
    let now = crate::runs::unix_now();
    repair_now_with(
        &github, workers, profile, repo, boss, number, asked, owner, from, now,
    )
    .await
}

/// [`repair_now`], asking GitHub with `github`, at `now`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn repair_now_with(
    github: &dyn Github,
    workers: &dyn Workers,
    profile: &Profile,
    repo: &Repo,
    boss: &By,
    number: u64,
    asked: &RepairAsk,
    owner: &By,
    from: &str,
    now: u64,
) -> Result<(Vec<String>, Answer)> {
    let (said, answer) = tend_scoped(
        github,
        Some(workers),
        profile,
        repo,
        boss,
        Tend::Repair(number, asked),
        now,
    )
    .await?;
    let open = Store::read(&profile.dir, repo)?
        .pull
        .filter(|pull| pull.number == number);
    let answer = answer.unwrap_or_else(|| Answer::Refused {
        why: match open.and_then(|pull| pull.following.waiting) {
            Some(waiting) => format!("no repair round can start now: {waiting}"),
            None => format!("#{number} of {} is no longer open", repo.slug),
        },
        confirm: false,
    });
    if let Answer::Started { worker, round } = &answer {
        let pull = Store::read(&profile.dir, repo)?.pull;
        // Whether the round runs on a worker that isn't theirs, as it was started: not what
        // the ask sent.
        let confirmed = pull
            .as_ref()
            .and_then(|pull| pull.repair.as_ref())
            .is_some_and(|repair| repair.confirmed && repair.round == *round);
        let url = pull
            .map(|pull| pull.url)
            .unwrap_or_else(|| format!("#{number}"));
        audit(
            profile,
            repo,
            owner,
            "",
            format!(
                "repair round {round} of development lessons pull request {url} of {} asked of \
                 {worker}{} by {} from {from}",
                repo.slug,
                if confirmed {
                    ", confirmed though not theirs"
                } else {
                    ""
                },
                owner.name
            ),
        );
    }
    Ok((said, answer))
}

/// What GitHub says of the stored pull request (see [`look`]).
enum Look {
    /// Where it stands, and whether it merges into another branch than the linked one.
    At(PullOutcome, bool),
    /// A foreign compaction that no longer merges into the linked branch: the boss stopped
    /// following it, and why.
    Retargeted(String),
}

async fn look(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
) -> Result<Look> {
    let (outcome, base) =
        crate::pulls::pull_outcome_and_base(github.api(), &repo.slug, pull.number).await?;
    let retargeted = base.is_some_and(|base| base != repo.branch);
    if pull.foreign_compaction() && retargeted {
        Store::update(&profile.dir, repo, |store| {
            store.pull.take_if(|open| open.number == pull.number);
        })?;
        return Ok(Look::Retargeted(format!(
            "Lessons compaction {} no longer merges into {}: the boss stopped following it and \
             left it on GitHub. The queue is unchanged",
            pull.url, repo.branch
        )));
    }
    // Older records dated a foreign compaction from discovery, not creation.
    if let PullOutcome::Open(Some(created)) = outcome
        && pull.foreign_compaction()
        && pull.at_unix != created
    {
        Store::update(&profile.dir, repo, |store| {
            if let Some(open) = &mut store.pull
                && open.number == pull.number
                && open.foreign_compaction()
            {
                open.at_unix = created;
            }
        })?;
    }
    if matches!(outcome, PullOutcome::Merged(_))
        && pull.foreign_compaction()
        && !pull.following.merged
    {
        Store::update(&profile.dir, repo, |store| {
            if let Some(open) = store.pull.as_mut().filter(|p| p.number == pull.number) {
                open.following.merged = true;
            }
        })?;
    }
    Ok(Look::At(outcome, retargeted))
}

/// Before lessons are gathered: finds a compaction open on GitHub, or one whose create reply
/// was lost, and settles one its owner closed. A merged one keeps holding new lessons until it
/// is followed. `said` gets what happened, in words, also before an error.
pub(super) async fn check_decline(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    now: u64,
    said: &mut Vec<String>,
) -> Result<()> {
    // A tending may still be opening the compaction, with its reply not recorded yet.
    let _one = tending(profile, repo).await;
    // Once more after one is settled: another can be open, and holds new lessons too.
    for _ in 0..2 {
        let found = find_compaction(github, profile, repo).await?;
        let Some(open) = super::open_pull(profile, repo)?.filter(|p| p.compaction) else {
            said.extend(found);
            break;
        };
        match look(github, profile, repo, &open).await? {
            Look::Retargeted(why) => said.push(why),
            Look::At(PullOutcome::Closed(at), _) => {
                said.extend(declined(profile, repo, &open, at.unwrap_or(now))?);
            }
            Look::At(..) => {
                said.extend(found);
                break;
            }
        }
    }
    Ok(())
}

/// Records a compaction the boss doesn't follow yet, if it has no lessons pull request. It
/// fetches only when there is one to look for.
async fn find_compaction(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
) -> Result<Option<String>> {
    let store = Store::read(&profile.dir, repo)?;
    if store.off
        || store.pull.is_some()
        || (!store.compaction.is_opening()
            && compaction::open_compactions(github.api(), repo)
                .await?
                .is_empty())
    {
        return Ok(None);
    }
    let base = github.fetch(repo).await?;
    let Some(skill) = development_skill(&repo.path, &base).await? else {
        return Ok(None);
    };
    compaction::existing(github, profile, repo, &skill, &base).await
}

pub(crate) async fn decline_compaction(
    profile: &Profile,
    repo: &Repo,
    url: &str,
    owner: &By,
) -> Result<Option<String>> {
    let github = github_of(profile, repo).await?;
    decline_with(&*github, profile, repo, url, owner).await
}

async fn decline_with(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    url: &str,
    owner: &By,
) -> Result<Option<String>> {
    let _one = tending(profile, repo).await;
    let Some(pull) = super::open_pull(profile, repo)?
        .filter(|pull| pull.foreign_compaction() && pull.url == url)
    else {
        return Ok(None);
    };
    // It may have closed already, as when GitHub's reply to an earlier Decline was lost.
    let closed = match look(github, profile, repo, &pull).await? {
        Look::Retargeted(why) => return Ok(Some(why)),
        Look::At(PullOutcome::Merged(_), _) => return Ok(None),
        Look::At(PullOutcome::Closed(at), _) => at,
        Look::At(PullOutcome::Open(_), _) => {
            github
                .close(
                    repo,
                    &pull,
                    "The owner declined this lessons compaction in Proofkin.",
                )
                .await?;
            None
        }
    };
    audit(
        profile,
        repo,
        owner,
        "",
        format!(
            "Lessons compaction {url} declined by {} from the web UI",
            owner.name
        ),
    );
    // A gathering may already have observed the confirmed close.
    let closed = closed.unwrap_or_else(crate::runs::unix_now);
    let notice = declined(profile, repo, &pull, closed)?
        .unwrap_or_else(|| format!("Closed lessons compaction {url}"));
    Ok(Some(notice))
}

/// Has the boss follow the open compaction at `url`, which it only watches, to its merge again
/// from its current head, as its owner `owner` asked (#4460): what to tell them. An error says
/// why it can't, as for a branch the boss has no record of pushing, or a change it couldn't have
/// drafted. Its owner still approves its merge.
pub async fn follow_compaction(
    profile: &Profile,
    repo: &Repo,
    url: &str,
    owner: &By,
) -> Result<String> {
    let github = github_of(profile, repo).await?;
    follow_with(&*github, profile, repo, url, owner).await
}

async fn follow_with(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    url: &str,
    owner: &By,
) -> Result<String> {
    let _one = tending(profile, repo).await;
    let Some(pull) = super::open_pull(profile, repo)?
        .filter(|pull| (pull.foreign_compaction() || pull.left_to_disowned()) && pull.url == url)
    else {
        bail!("{url} isn't a lessons compaction the boss only watches");
    };
    match look(github, profile, repo, &pull).await? {
        Look::Retargeted(why) => bail!(why),
        Look::At(PullOutcome::Open(_), _) => {}
        Look::At(..) => bail!("lessons compaction {url} is no longer open"),
    }
    let state = compaction::state_for(profile, repo, &pull.branch).await?;
    if let Some(why) = state.not_own(&pull.branch) {
        bail!(why.words());
    }
    let head = github.fetch_branch(repo, &pull.branch).await?;
    match compaction::follow_at(github, profile, repo, &pull, &state, &head, Whose::Asked).await? {
        At::Followed => {}
        At::Unrelated => bail!(Unfollowed::Unrelated.words()),
        At::Refused(why) => {
            bail!("The boss can't follow this compaction at its current commit: {why}: {REVIEW}")
        }
    }
    let at = head.get(..12).unwrap_or(&head);
    audit(
        profile,
        repo,
        owner,
        "",
        format!(
            "Lessons compaction {url} followed again at {at}, as {} asked",
            owner.name
        ),
    );
    Ok(format!(
        "The boss follows lessons compaction {url} again from {at}, for its owner to approve"
    ))
}

fn declined(
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
    closed: u64,
) -> Result<Option<String>> {
    Store::update(&profile.dir, repo, |store| {
        if store.pull.as_ref()?.number != pull.number {
            return None;
        }
        store.pull = None;
        store.compaction.declined(closed);
        Some(format!(
            "Lessons compaction {} of {} closed without merging. The queue is unchanged{}",
            pull.url,
            repo.slug,
            compaction::State::wait_notice(closed)
        ))
    })
}

/// Follows up lessons pull request `pull` of `repo` once it merged as commit `merged`, or
/// closed without merging (None): each of its lessons whose line isn't in the development
/// skill as it merged, or all of them, is remembered as rejected, which is audited, and the
/// others are forgotten: they are in the skill. What happened, in words; None when another
/// tending followed it first.
async fn followed(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    pull: &LessonsPull,
    merged: Option<&str>,
    now: u64,
) -> Result<Option<String>> {
    let mut merged_skill = None;
    let compacted = match merged {
        Some(commit) if pull.foreign_compaction() => {
            ensure_commit(github, repo, commit).await?;
            compaction::landed(repo, commit, &pull.file).await?
        }
        _ => pull.compaction,
    };
    let kept = match merged {
        Some(commit) => {
            ensure_commit(github, repo, commit).await?;
            let after = file_at(&repo.path, commit, &pull.file).await?;
            let kept = if pull.compaction {
                Vec::new()
            } else {
                let before = file_at(&repo.path, &pull.base, &pull.file)
                    .await
                    .unwrap_or_default();
                kept_in(&pull.lessons, &before, &after)
            };
            merged_skill = Some(after);
            kept
        }
        None => vec![false; pull.lessons.len()],
    };
    let why = if merged.is_some() { REMOVED } else { CLOSED };
    let rejected: Vec<Rejected> = pull
        .lessons
        .iter()
        .zip(&kept)
        .filter(|(_, kept)| !**kept)
        .map(|(lesson, _)| Rejected {
            lesson: lesson.clone(),
            why: why.to_owned(),
            pull_request: pull.url.clone(),
            rejected_unix: now,
        })
        .collect();
    let first = Store::update(&profile.dir, repo, |store| {
        if store
            .pull
            .as_ref()
            .is_none_or(|open| open.number != pull.number)
        {
            return false;
        }
        store.pull = None;
        if let Some(text) = &merged_skill {
            if compacted {
                store
                    .compaction
                    .finished(text, merged.filter(|_| !store.lessons.is_empty()));
            } else {
                store.compaction.observe(text);
                if store.compaction.flush_after.is_some() {
                    store.compaction.flush_after = merged.map(str::to_owned);
                }
            }
        }
        store.reject(rejected.iter().cloned());
        true
    })?;
    if !first {
        return Ok(None);
    }
    for gone in &rejected {
        audit(
            profile,
            repo,
            by,
            &line_of(&gone.lesson),
            format!(
                "development lesson {} of {} rejected: {why} ({})",
                gone.lesson.id, repo.slug, pull.url
            ),
        );
    }
    let (n, url, slug) = (rejected.len(), &pull.url, &repo.slug);
    if pull.compaction && !compacted {
        return Ok(Some(format!(
            "Pull request {url} of {slug} merged, but it doesn't count as a lessons compaction: \
             it didn't only shrink the development skill's Lessons section"
        )));
    }
    if pull.compaction {
        return Ok(Some(format!("Lessons compaction {url} of {slug} merged")));
    }
    Ok(Some(match merged {
        None => format!(
            "Lessons pull request {url} of {slug} closed without merging: its {} remembered as \
             rejected",
            plural(n, "lesson is", "lessons are")
        ),
        Some(_) => {
            let mut text = format!(
                "Lessons pull request {url} of {slug} merged: {} in its development skill now",
                plural(pull.lessons.len() - n, "lesson is", "lessons are")
            );
            if n > 0 {
                text += &format!(
                    "; {} remembered as rejected: {}",
                    plural(n, "is", "are"),
                    if n == 1 {
                        REMOVED
                    } else {
                        "their lines were removed in review"
                    }
                );
            }
            text
        }
    }))
}

/// `file` as `commit` of the clone at `clone` has it: empty when it hasn't the file.
pub(super) async fn file_at(clone: &Path, commit: &str, file: &str) -> Result<String> {
    let at = format!("{commit}:{file}");
    if git(clone, &["cat-file", "-e", &at]).await.is_err() {
        return Ok(String::new());
    }
    git(clone, &["show", &at]).await
}

/// Which of `lessons`, whose lines a lessons pull request added to a development skill whose
/// file said `before`, are in it as it merged (`after`): each whose line is a line `after` has
/// and `before` hadn't, as it was or as the owner edited it (see [`paired`]).
fn kept_in(lessons: &[Lesson], before: &str, after: &str) -> Vec<bool> {
    let old: HashSet<&str> = before.lines().map(str::trim).collect();
    let added: Vec<&str> = after
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !old.contains(line))
        .collect();
    paired(lessons, &added)
        .iter()
        .map(Option::is_some)
        .collect()
}

/// The line of `added`, lines a lessons pull request added to a development skill, that is
/// each of `lessons`' line, as it was or as the owner edited it, if one is. An edited line
/// still cites the lesson's evidence (its pull request and round), or says most of what the
/// lesson says ([`SAYS_MOST`]); each line is one lesson's, the likeliest's.
pub(super) fn paired(lessons: &[Lesson], added: &[&str]) -> Vec<Option<usize>> {
    let mut pairs = Vec::new();
    for (at, lesson) in lessons.iter().enumerate() {
        let own = line_of(lesson);
        for (on, line) in added.iter().enumerate() {
            let said = says_of(line, &lesson.text);
            let score = if *line == own {
                300
            } else if cites(line, lesson) {
                200 + said
            } else if said >= SAYS_MOST {
                said
            } else {
                continue;
            };
            pairs.push((score, at, on));
        }
    }
    pairs.sort_by_key(|&(score, at, on)| (std::cmp::Reverse(score), at, on));
    let mut lines = vec![None; lessons.len()];
    let mut taken = vec![false; added.len()];
    for (_, at, on) in pairs {
        if lines[at].is_none() && !taken[on] {
            lines[at] = Some(on);
            taken[on] = true;
        }
    }
    lines
}

/// How much of `lesson`'s words `line` says, in percent.
fn says_of(line: &str, lesson: &str) -> usize {
    let own = words(lesson);
    if own.is_empty() {
        return 0;
    }
    let theirs = words(lesson_said(line));
    own.iter().filter(|word| theirs.contains(*word)).count() * 100 / own.len()
}

/// Whether `line` cites one of `lesson`'s pieces of evidence: its pull request and round.
pub(super) fn cites(line: &str, lesson: &Lesson) -> bool {
    lesson.evidence.iter().any(|cited| {
        let piece = format!("#{} {}", cited.pull_request, cited.round);
        line.match_indices(&piece).any(|(at, _)| {
            line[at + piece.len()..]
                .chars()
                .next()
                .is_none_or(|next| !next.is_alphanumeric() && next != '-')
        })
    })
}

/// Proposes what is due (see [`propose_due`]), and counts a compaction that fails, so that the
/// next one waits longer (#4732). The waiting lessons that still fit are then proposed at once.
async fn propose(
    executor: Option<&dyn Executor>,
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    now: u64,
) -> Result<Option<String>> {
    let mut attempted = false;
    let compacts = Some(&mut attempted);
    let error = match propose_due(executor, github, profile, repo, by, now, compacts).await {
        Err(error) if attempted => error,
        done => return done,
    };
    let why = line(&format!("{error:#}"));
    let opening = Store::update(&profile.dir, repo, |store| {
        store.compaction.attempt_failed(why.clone());
        store.compaction.is_opening()
    })
    .with_context(|| format!("couldn't count this failed compaction: {error:#}"))?;
    // GitHub may yet show its pull request.
    if opening {
        return Err(error);
    }
    match propose_due(None, github, profile, repo, by, now, None).await {
        Ok(Some(said)) => Ok(Some(format!(
            "{}: couldn't compact its development skill: {why}. {said}",
            repo.slug
        ))),
        Ok(None) => Err(error),
        Err(lessons) => Err(error.context(format!(
            "couldn't propose the waiting lessons either: {lessons:#}"
        ))),
    }
}

/// Open a compaction or a batch of new lessons on the latest base. A compaction
/// neither consumes nor rejects any waiting lessons. `attempted` is as for
/// [`compaction::draft`]; without it, only lessons are proposed.
async fn propose_due(
    executor: Option<&dyn Executor>,
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    by: &By,
    now: u64,
    attempted: Option<&mut bool>,
) -> Result<Option<String>> {
    let store = Store::read(&profile.dir, repo)?;
    if store.off || store.pull.is_some() || !store.draft_due(profile, repo, now) {
        return Ok(None);
    }
    let base = github.fetch(repo).await?;
    if let Some(merged) = &store.compaction.flush_after
        && merged != &base
        && merge::merge_base(repo, merged, &base).await? != *merged
    {
        return Ok(Some(format!(
            "{}: waiting for {} to include the previous merge before proposing queued lessons",
            repo.slug, repo.branch
        )));
    }
    let Some(skill) = development_skill(&repo.path, &base).await? else {
        bail!(
            "its {} keeps no development skill in {} to add lessons to",
            repo.branch,
            crate::repository_skills::DIR
        );
    };
    let store = if store.compaction.has_tried() {
        Store::update(&profile.dir, repo, |store| {
            store.compaction.look(&skill.text, now)
        })?;
        Store::read(&profile.dir, repo)?
    } else {
        store
    };
    // Even below the margin: the base may have shrunk since the compaction opened.
    if let Some(notice) = compaction::existing(github, profile, repo, &skill, &base).await? {
        return Ok(Some(notice));
    }
    // The lessons that still fit don't wait out the failed attempts, unless GitHub may yet show
    // the pull request of the last one.
    let left = super::left_to_boss(profile, repo);
    let waits = now < store.compaction.retry_at;
    if waits && store.compaction.is_opening() {
        return Ok(None);
    }
    // The next compaction may make room for a lesson that doesn't fit: nothing to say of it.
    let quiet = !left && (waits || attempted.is_none());
    // A decline delays another compaction, not ordinary lessons that still fit.
    let draft = if store.compaction.flush_after.is_some() || store.compaction.waiting(now) {
        None
    } else if left {
        if store.compaction.is_opening() {
            Store::update(&profile.dir, repo, |store| {
                store.compaction.forget_opening()
            })?;
        }
        None
    } else if let Some(attempted) = attempted.filter(|_| !waits) {
        Box::pin(compaction::draft(
            executor, profile, repo, &base, &skill, now, attempted,
        ))
        .await?
    } else {
        None
    };
    let compaction = draft.is_some();
    let (content, chosen, left_out, warning, title, body) = if let Some(draft) = draft {
        let title = format!("Compact the development lessons in {}", skill.name);
        (
            draft.skill,
            Vec::new(),
            Vec::new(),
            draft.warning,
            title,
            draft.body,
        )
    } else {
        let (fresh, mut left_out) = deduplicated(&store.lessons, &skill.text, &store.rejected);
        if !left_out.is_empty() {
            let gone: HashSet<&str> = left_out.iter().map(|(id, _)| id.as_str()).collect();
            Store::update(&profile.dir, repo, |store| {
                store
                    .lessons
                    .retain(|lesson| !gone.contains(lesson.id.as_str()));
                if store.lessons.is_empty() {
                    store.compaction.flush_after = None;
                }
            })?;
        }
        if !due(&fresh, now) && (store.compaction.flush_after.is_none() || fresh.is_empty()) {
            return Ok(None);
        }
        let Fit {
            content,
            chosen,
            refused,
            warning,
        } = fitted(&skill.text, fresh);
        // A later base may have room for them. Unlike duplicates, these stay in the queue.
        left_out.extend(refused);
        if chosen.is_empty() {
            if store.compaction.flush_after.is_some() {
                Store::update(&profile.dir, repo, |store| {
                    store.compaction.flush_after = None
                })?;
            }
            if quiet {
                return Ok(None);
            }
            let said = format!(
                "{}: no lessons proposed for {}{warning}",
                repo.slug, skill.file
            );
            audit(profile, repo, by, &skill.text, said.clone());
            return Ok(Some(said));
        }
        let title = format!(
            "Add {} to the skill {}",
            plural(chosen.len(), "development lesson", "development lessons"),
            skill.name
        );
        let body = description(&skill.file, &chosen, &warning);
        (content, chosen, left_out, warning, title, body)
    };
    // The owner may have switched lessons off during the model call.
    let current = Store::read(&profile.dir, repo)?;
    if current.off || current.pull.is_some() {
        return Ok(None);
    }
    // A model call can take minutes. Use the latest labels and don't publish a stale edit.
    let base = if compaction {
        let latest = github.fetch(repo).await?;
        if latest != base
            && development_skill(&repo.path, &latest)
                .await?
                .is_none_or(|s| s.file != skill.file || s.text != skill.text)
        {
            bail!("the development skill changed while drafting its compaction; retrying later");
        }
        latest
    } else {
        base
    };
    let labels = pr_labels(repo, &base).await?;
    let commit = commit_file(profile, repo, &base, &skill.file, &content, &title).await?;
    let rewrite = if compaction {
        let committed = file_at(&repo.path, &commit, &skill.file).await?;
        if committed.replace("\r\n", "\n") != content.replace("\r\n", "\n") {
            bail!("the committed development skill differs from the checked compaction");
        }
        if let Some(notice) = compaction::existing(github, profile, repo, &skill, &base).await? {
            return Ok(Some(notice));
        }
        Some(
            compaction::skill_entry(repo, &commit, &skill.file)
                .await?
                .context("the committed compaction is missing its development skill")?,
        )
    } else {
        None
    };
    let branch = if compaction {
        store.compaction.branch(&skill.text)
    } else {
        format!("{BRANCH}{now}")
    };
    let after = if compaction {
        compaction::newest_from(github.api(), repo, &branch).await?
    } else {
        0
    };
    // Its boss may have connected, or begun to tend it, since the model was asked (#4732): then
    // only the waiting lessons are proposed.
    if compaction && super::left_to_boss(profile, repo) {
        return Box::pin(propose_due(None, github, profile, repo, by, now, None)).await;
    }
    github
        .push(repo, &commit, &branch)
        .await
        .with_context(|| format!("pushing {branch}"))?;
    if let Some(rewrite) = rewrite {
        Store::update(&profile.dir, repo, |store| {
            store
                .compaction
                .remember_opening(&branch, &commit, &skill, rewrite, &warning, after)
        })?;
    }
    let url = github.open(repo, &branch, &title, &body).await?;
    let number = number_of(&url)
        .with_context(|| format!("GitHub didn't say which pull request it opened: {url}"))?;
    let ids: Vec<String> = chosen.iter().map(|lesson| lesson.id.clone()).collect();
    let pull = LessonsPull {
        number,
        url: url.clone(),
        branch: branch.clone(),
        file: skill.file.clone(),
        base,
        labels: labels.clone(),
        at_unix: now,
        lessons: chosen,
        compaction,
        size_warning: warning.clone(),
        commit: commit.clone(),
        following: Following::opened(),
        repair: None,
        rewritten: Vec::new(),
        opened_by: None,
        left_to: None,
        on_ask: false,
    };
    let n = pull.lessons.len();
    Store::update(&profile.dir, repo, |store| {
        store.lessons.retain(|lesson| !ids.contains(&lesson.id));
        if compaction {
            store.compaction.finished(&skill.text, None);
        } else if store.lessons.is_empty() {
            store.compaction.flush_after = None;
        }
        store.pull = Some(pull);
    })?;
    let mut origin = format!(
        "development lessons pull request {url} of {} (branch {branch}, commit {}, file {}): \
         lessons {}",
        repo.slug,
        commit.get(..12).unwrap_or(&commit),
        skill.file,
        if compaction {
            "compaction".into()
        } else {
            ids.join(", ")
        }
    );
    for (id, why) in &left_out {
        origin += &format!("; lesson {id} left out: {why}");
    }
    origin += &warning;
    audit(profile, repo, by, &content, origin);
    let labeled = label_pull(github, repo, number, &labels).await;
    if compaction {
        return Ok(Some(format!(
            "Opened pull request {url} to compact {}'s development skill ({}), for its \
             owner to approve{warning}{labeled}",
            repo.slug, skill.file
        )));
    }
    Ok(Some(format!(
        "Opened pull request {url}: it adds {} to {}'s development skill ({}), for its owner to \
         review{warning}{labeled}",
        plural(n, "development lesson", "development lessons"),
        repo.slug,
        skill.file
    )))
}

pub(super) async fn pr_labels(repo: &Repo, base: &str) -> Result<Vec<String>> {
    let conventions = Conventions::read_at(&repo.path, base)
        .await
        .with_context(|| format!("reading {} on {}", conventions::FILE, repo.branch))?;
    Ok(conventions.map_or_else(Vec::new, |c| conventions::distinct_labels(&c.pr_labels)))
}

/// Label only after saving the open pull request: a failed write mustn't open a second one.
pub(super) async fn label_pull(
    github: &dyn Github,
    repo: &Repo,
    number: u64,
    labels: &[String],
) -> String {
    if labels.is_empty() {
        return String::new();
    }
    match github.add_labels(repo, number, labels).await {
        Ok(()) => format!(".{}", crate::pulls::labels_text(labels, &[])),
        Err(error) => format!(
            ". Couldn't confirm the labels on #{number}: {}. Add {} on GitHub before merging.",
            line(&format!("{error:#}")),
            labels.join(", ")
        ),
    }
}

/// Of the lessons `waiting`, those a lessons pull request proposes to the development skill
/// whose file says `text`: each that the skill doesn't say already, that its owner didn't
/// reject before (`rejected`) and that no earlier one says; and the ids of those left out,
/// with why.
fn deduplicated(
    waiting: &[Lesson],
    text: &str,
    rejected: &[Rejected],
) -> (Vec<Lesson>, Vec<(String, &'static str)>) {
    let mut fresh: Vec<Lesson> = Vec::new();
    let mut left_out = Vec::new();
    for lesson in waiting {
        let why = if let Err(why) = spanned(&lesson.text) {
            Some(why)
        } else if says(text, &lesson.text) {
            Some(SAID)
        } else if rejected
            .iter()
            .any(|gone| same(&gone.lesson.text, &lesson.text))
        {
            Some(super::REJECTED_BEFORE)
        } else if fresh
            .iter()
            .any(|earlier| same(&earlier.text, &lesson.text))
        {
            Some(TWICE)
        } else {
            None
        };
        match why {
            Some(why) => left_out.push((lesson.id.clone(), why)),
            None => fresh.push(lesson.clone()),
        }
    }
    (fresh, left_out)
}

pub(super) struct Fit {
    content: String,
    pub(super) chosen: Vec<Lesson>,
    pub(super) refused: Vec<(String, &'static str)>,
    pub(super) warning: String,
}

/// Fit the actual Markdown, including the heading and evidence, both when gathering
/// lessons and when proposing them against the latest base.
pub(super) fn fitted(text: &str, fresh: Vec<Lesson>) -> Fit {
    let mut content = text.to_owned();
    let mut chosen = Vec::new();
    let mut refused = Vec::new();
    let mut lines = Vec::new();
    let mut first_over = None;
    for lesson in fresh.into_iter().take(MAX_PER_PULL) {
        lines.push(line_of(&lesson));
        let next = with_lessons(text, &lines);
        let size = lf_bytes(next.as_bytes());
        if size > MAX_SKILL_BYTES {
            first_over.get_or_insert(size);
            lines.pop();
            refused.push((lesson.id, "its line would exceed the skill's byte limit"));
            continue;
        }
        chosen.push(lesson);
        content = next;
    }
    let mut warning = size_warning(text, &content);
    if let Some(size) = first_over {
        warning += &format!(
            ". Refused {}: the first would bring the skill to {size} bytes, over the \
             {MAX_SKILL_BYTES} byte limit. Merge or drop the oldest lessons to make room",
            plural(refused.len(), "lesson", "lessons")
        );
    }
    Fit {
        content,
        chosen,
        refused,
        warning,
    }
}

pub(super) fn over_margin(bytes: u64) -> bool {
    bytes * 10 > MAX_SKILL_BYTES * 9
}

pub(super) fn size_warning(text: &str, content: &str) -> String {
    let current = lf_bytes(text.as_bytes());
    let proposed = lf_bytes(content.as_bytes());
    if !over_margin(current.max(proposed)) {
        return String::new();
    }

    let change = if current == proposed {
        String::new()
    } else {
        format!(", {proposed} with the proposed lessons")
    };
    format!(
        ". Warning: the development skill exceeds 90% of its {MAX_SKILL_BYTES} byte limit \
         ({current} bytes now{change}, counting CRLF as LF)"
    )
}

/// `text`, a development skill's file, with `lines` at the end of its Lessons section, which
/// is added at its end when it has none. Its line endings stay as they are.
pub(super) fn with_lessons(text: &str, lines: &[String]) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut all: Vec<&str> = text.lines().collect();
    let found = headings(&all);
    let title = SECTION.trim_start_matches('#').trim();
    let lessons = found.iter().position(|&(at, level)| {
        level == 2
            && all[at]
                .trim()
                .trim_matches('#')
                .trim()
                .eq_ignore_ascii_case(title)
    });
    let new = lines.iter().map(String::as_str);
    match lessons {
        Some(n) => {
            let at = found[n].0;
            let end = found[n + 1..]
                .iter()
                .find(|&&(_, level)| level <= 2)
                .map_or(all.len(), |&(next, _)| next);
            let mut insert = end;
            while insert > at + 1 && all[insert - 1].trim().is_empty() {
                insert -= 1;
            }
            let mut added = Vec::new();
            if insert == at + 1 {
                added.push("");
            }
            added.extend(new);
            if all.get(insert).is_some_and(|next| !next.trim().is_empty()) {
                added.push("");
            }
            all.splice(insert..insert, added);
        }
        None => {
            while all.last().is_some_and(|last| last.trim().is_empty()) {
                all.pop();
            }
            if !all.is_empty() {
                all.push("");
            }
            all.extend([SECTION, ""]);
            all.extend(new);
        }
    }
    let mut out = all.join(newline);
    out.push_str(newline);
    out
}

/// The headings of a skill file's `lines`, after its front matter and outside its code
/// blocks: each line's index and level.
pub(super) fn headings(lines: &[&str]) -> Vec<(usize, usize)> {
    let opens = |line: &str| line.trim_start_matches('\u{feff}').trim_end() == "---";
    let body = match lines.first() {
        Some(first) if opens(first) => lines
            .iter()
            .skip(1)
            .position(|line| line.trim_end() == "---")
            .map_or(0, |close| close + 2),
        _ => 0,
    };
    let mut fence: Option<&str> = None;
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate().skip(body) {
        let trimmed = line.trim_start();
        let mark = ["```", "~~~"]
            .into_iter()
            .find(|mark| trimmed.starts_with(mark));
        match (fence, mark) {
            (Some(open), Some(mark)) if open == mark => fence = None,
            (Some(_), _) => {}
            (None, Some(mark)) => fence = Some(mark),
            (None, None) => {
                let level = trimmed.chars().take_while(|&c| c == '#').count();
                let heading = (1..=6).contains(&level)
                    && line.len() - trimmed.len() <= 3
                    && trimmed[level..]
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace);
                if heading {
                    found.push((at, level));
                }
            }
        }
    }
    found
}

/// Commits `content` as `file` on commit `base` of `repo`'s clone, in a checkout of its own
/// under the folder's worktrees, as a repository skill's pull request is (see
/// [`crate::repo_skill::open_pull_request`]): the commit. The file is written with the line
/// endings git checked it out with, so that only its lines change.
pub(super) async fn commit_file(
    profile: &Profile,
    repo: &Repo,
    base: &str,
    file: &str,
    content: &str,
    title: &str,
) -> Result<String> {
    let root = profile.worktrees_dir().join(&repo.name);
    let checkout = Worktree::for_check(&repo.path, &root, base)
        .await
        .with_context(|| format!("checking out {}", repo.branch))?;
    let path = checkout.path.join(file);
    // Only the skill's own file: a link could point anywhere.
    if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
        bail!("{file} isn't a file in the repository");
    }
    let checked_out = std::fs::read(&path).with_context(|| format!("reading {file}"))?;
    let crlf = checked_out.windows(2).any(|pair| pair == b"\r\n");
    let lf = content.replace("\r\n", "\n");
    let written = if crlf { lf.replace('\n', "\r\n") } else { lf };
    std::fs::write(&path, written).with_context(|| format!("writing {file}"))?;
    let (commit, _) = checkout.commit(title).await?;
    commit
        .commit
        .with_context(|| format!("{file} on {} says that already", repo.branch))
}

/// The number of the pull request at `url`.
pub(super) fn number_of(url: &str) -> Option<u64> {
    let (_, number) = url.trim().trim_end_matches('/').rsplit_once("/pull/")?;
    number.parse().ok().filter(|number| *number > 0)
}

/// The description of the lessons pull request that adds `lessons` to `file`, the
/// repository's development skill.
pub(super) fn description(file: &str, lessons: &[Lesson], warning: &str) -> String {
    let pulls: BTreeSet<u64> = lessons
        .iter()
        .flat_map(|lesson| &lesson.evidence)
        .map(|cited| cited.pull_request)
        .collect();
    let from: Vec<String> = pulls.iter().map(|number| format!("#{number}")).collect();
    let them = if lessons.len() == 1 { "it" } else { "them" };
    format!(
        "This adds {} to `{file}`, this repository's development skill for Proofkin, in its \
         `{SECTION}` section. The boss's model drew {them} from what merged pull requests ({}) \
         had to learn by failing: their CI-fix rounds, their review rounds and the checks their \
         plan's steps fixed between attempts. Each line cites its evidence: the pull request, \
         the round and that round's commit{warning}.\n\n\
         Review {them} as you review code: once merged, every model task in a folder of this \
         repository follows this skill, whichever peer runs it. Edit a line to keep its lesson \
         in your words, or remove it to reject the lesson. A lesson whose line you remove, and \
         every lesson here if you close this pull request without merging it, is never \
         proposed again.\n",
        plural(lessons.len(), "development lesson", "development lessons"),
        from.join(", ")
    )
}

/// `n` and `one` or `many`, as `n` is 1 or not: "1 lesson is", "2 lessons are".
pub(super) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Records `origin`, what happened to `repo`'s development lessons or its other merge settings
/// (see [`super::set_deps`]), which `by` did, in `profile`'s audit, with the SHA-256 and length
/// of the text it is about (a lessons pull request's skill file, a rejected lesson's line, a
/// pull request's title; none for a switch change), not the text.
pub(crate) fn audit(profile: &Profile, repo: &Repo, by: &By, about: &str, origin: String) {
    AuditLog::new(profile.audit_path()).record(&audit_entry(profile, repo, by, about, origin));
}

/// [`audit`], failing when the log can't be written: for what may not go on unrecorded.
pub(crate) fn try_audit(
    profile: &Profile,
    repo: &Repo,
    by: &By,
    about: &str,
    origin: String,
) -> Result<()> {
    let path = profile.audit_path();
    AuditLog::new(path.clone())
        .try_append(&audit_entry(profile, repo, by, about, origin))
        .with_context(|| format!("writing the audit log {}", path.display()))
}

fn audit_entry(profile: &Profile, repo: &Repo, by: &By, about: &str, origin: String) -> AuditEntry {
    let provider = crate::plan_draft::provider_for(profile, None).unwrap_or(Provider::Copilot);
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    AuditEntry {
        ts_ms,
        peer: by.name.clone(),
        peer_id: by.id.clone(),
        task_id: 0,
        provider,
        share: repo.name.clone(),
        access: None,
        outcome: Outcome::Done,
        duration_ms: 0,
        prompt_sha256: sha256_hex(about.as_bytes()),
        prompt_chars: about.chars().count(),
        error: None,
        origin: Some(origin),
        team: false,
        model: None,
        fallback: None,
        usage: None,
        agent: None,
        attempts: None,
        checks: None,
        workspace_processes: None,
        refused_by: None,
        approval_note: None,
        automatic_merge: false,
        timed_out: false,
        account: None,
        mcp: Vec::new(),
        images: Vec::new(),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::{LazyLock, Mutex};

    use serde_json::{Value, json};

    use super::super::repair;
    use super::super::repair::tests::FakeWorkers;
    use super::super::tests::{
        FakeGithub, Gathering, LOG, answer, ci_fixed, gathering, github, merged_run, run_git, told,
    };
    use super::super::{Observed, Thread, Trace, after_run, finish, lessons, merged_pulls};
    use super::*;
    use crate::factory::draft::tests::Scripted;
    use crate::pulls::approvals::path_matches;
    use crate::pulls::peer_approve::DEFAULT_NEVER_APPROVE;

    const SKILL: &str = ".proofkin/skills/app-dev.md";
    const CENTS: &str =
        "Sum totals in integer cents: floats round, and the totals tests compare exact amounts.";
    const FIXTURES: &str = "Regenerate the report fixtures whenever the report's format \
                            changes: the snapshot tests compare them byte for byte.";
    const LOCK: &str =
        "Commit Cargo.lock with every dependency change: CI builds with --locked and fails.";
    const CLIPPY: &str =
        "Run clippy with -D warnings before pushing: CI treats every warning as an error.";
    const WINDOWS: &str =
        "Build paths with Path::join, never with slashes: the Windows job fails on them.";
    const TIMEOUT: &str =
        "Give each network test a timeout of its own: one that hangs stalls the CI job.";

    fn boss() -> By {
        By {
            name: "boss".into(),
            id: "boss-id".into(),
        }
    }

    fn owner() -> By {
        By {
            name: "alice".into(),
            id: "alice-id".into(),
        }
    }

    /// The boss gathers pull request `number` of acme/app, which merged as the clone's last
    /// commit after a CI-fix round, and its model proposes `texts`, each citing that round;
    /// then it tends the repository's lessons at `now`. What it noticed.
    async fn learn(
        g: &Gathering,
        github: &FakeGithub,
        number: u64,
        texts: &[&str],
        now: u64,
    ) -> Vec<String> {
        learn_with(g, github, number, texts, now, None).await
    }

    async fn learn_with(
        g: &Gathering,
        github: &FakeGithub,
        number: u64,
        texts: &[&str],
        now: u64,
        compaction: Option<String>,
    ) -> Vec<String> {
        let trace = Trace::default();
        let fixed = ["src/lib.rs".to_owned()];
        let fact = ci_fixed("test", LOG, &g.fix, &fixed);
        told(&trace, "ship", Some(number), fact);
        github.set(number, "MERGED", &g.merged);
        github.ran(&g.fix, "test", 1, "success");
        let cites = json!([{ "pull_request": number, "round": "ci-1", "commit": &g.fix[..7] }]);
        let proposed: Vec<Value> = texts
            .iter()
            .map(|text| json!({ "text": text, "evidence": cites }))
            .collect();
        let mut answers = vec![answer(json!(proposed))];
        answers.extend(compaction);
        let model = Scripted::new(&answers);
        let run = merged_run(&g.plan, &"b".repeat(40));
        let pulls = merged_pulls(&g.plan, &run, &trace);
        let notices = Mutex::new(Vec::new());
        after_run(
            Some(&model),
            github,
            &g.profile,
            &pulls,
            &run,
            now,
            &|line: String| notices.lock().unwrap().push(line),
        )
        .await
        .unwrap();
        notices.into_inner().unwrap()
    }

    async fn learn_then_wait(g: &Gathering, github: &FakeGithub, now: u64) -> Vec<String> {
        let mut said = learn(g, github, 12, &[CENTS], now - WEEK).await;
        said.extend(
            tend(github, None, &g.profile, &g.repo, &boss(), now)
                .await
                .unwrap(),
        );
        said
    }

    /// The development skill as commit `commit` of the clone has it.
    async fn skill_at(g: &Gathering, commit: &str) -> String {
        run_git(&g.repo.path, &["show", &format!("{commit}:{SKILL}")]).await
    }

    /// Commits `text` as the development skill on the clone's branch, as a pull request that
    /// merges there does: the commit.
    async fn merge_skill(g: &Gathering, text: &str) -> String {
        std::fs::write(g.repo.path.join(SKILL), format!("{text}\n")).unwrap();
        run_git(&g.repo.path, &["add", "-A"]).await;
        run_git(
            &g.repo.path,
            &["commit", "-q", "-m", "Merge pull request #31"],
        )
        .await;
        run_git(&g.repo.path, &["rev-parse", "HEAD"]).await
    }

    /// Lesson `n`, waiting since `at_unix`, from pull request #20 + `n`.
    fn waiting(n: u64, text: &str, at_unix: u64) -> Lesson {
        Lesson {
            id: format!("{n:016x}"),
            text: text.to_owned(),
            evidence: vec![Cited {
                pull_request: 20 + n,
                round: "ci-1".into(),
                commit: "d4".repeat(20),
            }],
            run: "run-0".into(),
            at_unix,
            review_trusted: None,
        }
    }

    /// A week and an hour after `now`: lessons kept since `now` have waited a week.
    fn week_after(now: u64) -> u64 {
        now + WEEK + 3600
    }

    /// A 300-line skill of `bytes` UTF-8 bytes with LF, committed with CRLF.
    async fn commit_crlf_skill(g: &Gathering, bytes: usize) -> String {
        let mut text = String::from("\u{feff}---\nname: app-dev\n---\n");
        text.push_str(&"Check the caf\u{e9} menu.\n".repeat(296));
        text.push_str(&"x".repeat(bytes - text.len() - 1));
        text.push('\n');
        let crlf = text.replace('\n', "\r\n");
        assert_eq!(crlf.len(), bytes + 300);
        merge_skill(g, crlf.strip_suffix('\n').unwrap()).await
    }

    async fn crlf_skill(bytes: usize) -> Gathering {
        let mut g = gathering().await;
        g.merged = commit_crlf_skill(&g, bytes).await;
        g
    }

    fn cents_addition() -> String {
        format!("\n## Lessons\n\n- {CENTS} (evidence: #12 ci-1 c1c1c1c1c1c1)\n")
    }

    /// The boss has gathered from pull requests `pulls` so far, and from no other.
    fn gathers(g: &Gathering, pulls: &[u64]) {
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.gathered = pulls.to_vec()
        })
        .unwrap();
    }

    /// A full skill, of a boss that has gathered from pull request #1.
    /// The original is `bytes` by LF. Shortening the wordy lines, combining the two
    /// totals lessons and dropping the obsolete one saves all but `target` bytes.
    async fn full_skill(g: &mut Gathering, bytes: usize, target: usize) -> (FakeGithub, String) {
        let mut old = String::from(
            "- Use cents for totals. (evidence: #1 ci-1 aaaaaaa)\n\
             - Sum totals in cents. (evidence: #2 ci-1 bbbbbbb)\n\
             - Rebuild `old.c`. (evidence: #3 ci-1 ccccccc)\n",
        );
        let mut shortened = Vec::new();
        let mut new =
            String::from("- Use cents for totals. (evidence: #1 ci-1 aaaaaaa, #2 ci-1 bbbbbbb)\n");
        for i in 4..54 {
            let evidence = format!("(evidence: #{i} ci-1 ddddddd)\n");
            new += &format!("- Check fixture {i}. {evidence}");
            shortened.push(json!({"lesson": i, "text": format!("Check fixture {i}.")}));
            old += &format!(
                "- Check fixture {i}. {}{evidence}",
                "Be sure to check. ".repeat(10)
            );
        }
        let mut prefix = format!(
            "---\nname: app-dev\n---\n{}",
            "Use `src/lib.rs`.\n".repeat(250)
        );
        let heading = "\n## Lessons\n\n";
        prefix += &"x".repeat(target - new.len() - prefix.len() - heading.len());
        prefix += heading;
        let extra = bytes - prefix.len() - old.len();
        old = old.replacen("Rebuild", &format!("{}Rebuild", " ".repeat(extra)), 1);
        let text = format!("{prefix}{old}").replace('\n', "\r\n");
        assert_eq!(lf_bytes(text.as_bytes()), bytes as u64);
        std::fs::write(
            g.repo.path.join(conventions::FILE),
            "---\npr_labels: windows\n---\n",
        )
        .unwrap();
        g.merged = merge_skill(g, text.strip_suffix('\n').unwrap()).await;
        gathers(g, &[1]);
        let rewrite = json!({
            "shortened": shortened,
            "merged": [{"lessons": [1, 2], "text": "Use cents for totals.",
                        "why": "Both require the same units for totals"}],
            "dropped": [{"lesson": 3, "why": "old.c no longer exists"}]
        })
        .to_string();
        (FakeGithub::new(&g.merged), rewrite)
    }

    #[tokio::test]
    async fn only_the_development_skill_above_the_lf_margin_gets_a_compaction() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, rewrite) = full_skill(&mut g, 58_982, 48_000).await;
        let review = g.repo.path.join(".proofkin/skills/app-review.md");
        let text = std::fs::read_to_string(g.repo.path.join(SKILL)).unwrap();
        assert!(text.len() > 58_983);
        std::fs::write(&review, text.replace("app-dev", "app-review")).unwrap();
        run_git(&g.repo.path, &["add", "-A"]).await;
        run_git(&g.repo.path, &["commit", "-qm", "Large review skill"]).await;
        github.moved(&run_git(&g.repo.path, &["rev-parse", "HEAD"]).await);
        assert!(!scheduled(&g.profile, &g.repo, now).unwrap().1);
        let model = Scripted::new(&[rewrite]);
        let run = merged_run(&g.plan, &"b".repeat(40));
        // Even a stale local hint must not compact a smaller fetched development skill.
        let larger = text.replacen("Use cents", "Use  cents", 1);
        std::fs::write(g.repo.path.join(SKILL), &larger).unwrap();
        assert!(scheduled(&g.profile, &g.repo, now).unwrap().1);
        after_run(Some(&model), &github, &g.profile, &[], &run, now, &|_| {})
            .await
            .unwrap();
        assert!(model.asked().is_empty() && github.opened().is_empty());
        g.merged = merge_skill(&g, larger.strip_suffix('\n').unwrap()).await;
        github.moved(&g.merged);
        let said = learn_with(
            &g,
            &github,
            12,
            &[LOCK],
            now + 1,
            Some(
                json!({"merged": [], "shortened": [], "dropped": [
                    {"lesson": 3, "why": "old.c is gone"}
                ]})
                .to_string(),
            ),
        )
        .await;
        assert_eq!(github.opened().len(), 1, "{said:?}");
        let pull = &github.opened()[0];
        assert!(pull.body.contains("58983"));
        assert_eq!(
            file_at(&g.repo.path, &pull.commit, ".proofkin/skills/app-review.md")
                .await
                .unwrap(),
            std::fs::read_to_string(review).unwrap()
        );
    }

    #[tokio::test]
    async fn a_full_skill_gets_one_compaction_then_queued_lessons_after_owner_approval() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        let model = Scripted::new(&[rewrite]);
        let now = 1_700_000_000;
        let queued = waiting(1, FIXTURES, now);
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.merge = MergeMode::Auto;
            store.lessons.push(queued.clone());
        })
        .unwrap();
        let run = merged_run(&g.plan, &"b".repeat(40));
        after_run(Some(&model), &github, &g.profile, &[], &run, now, &|_| {})
            .await
            .unwrap();
        let asked = model.asked();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].0.prompt.contains("80%"));
        assert!(!asked[0].0.prompt.contains("REVIEW-SKILL-TEXT"));
        let opened = github.opened();
        assert_eq!(opened.len(), 1);
        let pull = &opened[0];
        assert_eq!(pull.labels, ["windows"]);
        for part in [
            "Merged lesson 1",
            "Use cents for totals.",
            "Merged lesson 2",
            "Sum totals in cents.",
            "Both require the same units for totals",
            "Dropped lesson 3",
            "Rebuild `old.c`.",
            "old.c no longer exists",
            "62260",
            "52428",
        ] {
            assert!(pull.body.contains(part), "missing {part}: {}", pull.body);
        }
        assert!(!pull.body.contains("couldn't get under"));
        let range = format!("{}^..{}", pull.commit, pull.commit);
        assert_eq!(
            run_git(&g.repo.path, &["diff", "--name-only", &range]).await,
            SKILL
        );
        let text = file_at(&g.repo.path, &pull.commit, SKILL).await.unwrap();
        assert_eq!(lf_bytes(text.as_bytes()), 52_428);
        assert!(lf_bytes(text.as_bytes()) * 5 < MAX_SKILL_BYTES * 4);
        assert!(
            text.contains("Use cents for totals. (evidence: #1 ci-1 aaaaaaa, #2 ci-1 bbbbbbb)")
        );
        assert!(!text.contains("Sum totals") && !text.contains("old.c"));
        assert!(!text.contains(FIXTURES));

        let open = || listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        assert!(open().compaction);
        assert_eq!(MergeMode::Auto.for_pull(open().compaction), MergeMode::Ask);
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 1)
            .await
            .unwrap();
        assert!(!open().asking);
        github.ci_fails(31, &["windows"]);
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 2)
            .await
            .unwrap();
        assert!(!open().asking);
        assert!(merge::approve(&g.profile, &g.repo, &pull.commit, &owner(), "web UI").is_err());
        github.ready(31, "ready");
        for at in [now + 3, now + 2 * merge::GRACE] {
            tend(&github, None, &g.profile, &g.repo, &boss(), at)
                .await
                .unwrap();
            assert_eq!(open().asked.as_ref(), Some(&pull.commit));
        }
        assert_eq!(github.opened().len(), 1);
        assert_eq!(lessons(&g.profile, &g.repo).unwrap(), [queued]);
        assert!(!github.calls().contains(&"merged #31".into()));
        assert!(merge::approve(&g.profile, &g.repo, &g.merged, &owner(), "web UI").is_err());
        merge::approve(&g.profile, &g.repo, &pull.commit, &owner(), "web UI").unwrap();
        let changed = commit_file(
            &g.profile,
            &g.repo,
            &pull.commit,
            SKILL,
            &text.replace("Use cents for totals.", "Use dollars for totals."),
            "Edit compacted lesson",
        )
        .await
        .unwrap();
        github.pushed_by_other(&pull.branch, &changed);
        tend(
            &github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            now + 2 * merge::GRACE + 1,
        )
        .await
        .unwrap();
        assert!(!github.calls().contains(&"merged #31".into()));
        assert!(!open().asking);
        github.pushed_by_other(&pull.branch, &pull.commit);
        let later = now + 3 * merge::GRACE;
        tend_scoped(
            &github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            Tend::Pull(31),
            later,
        )
        .await
        .unwrap();
        assert!(github.calls().contains(&"merged #31".into()));
        github.moved(&pull.commit);
        assert!(scheduled(&g.profile, &g.repo, later).unwrap().1);
        tend_scoped(
            &github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            Tend::Draft,
            later,
        )
        .await
        .unwrap();
        let opened = github.opened();
        assert_eq!(opened.len(), 2);
        let next = skill_at(&g, &opened[1].commit).await;
        assert!(next.contains(FIXTURES) && !next.contains("old.c"));
    }

    /// Issue #3995: an approved compaction the boss then can't merge at the same head doesn't
    /// say it is approved meanwhile: when it needs a repair, only until it is ready again, and
    /// when the skill changed on its base.
    #[tokio::test]
    async fn an_approved_compaction_left_to_its_owner_at_the_same_head_shows_no_approval() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        let now = 1_700_000_000;
        let run = merged_run(&g.plan, &"b".repeat(40));
        let model = Scripted::new(&[rewrite]);
        after_run(Some(&model), &github, &g.profile, &[], &run, now, &|_| {})
            .await
            .unwrap();
        let head = github.opened()[0].commit.clone();
        let look = async |state: &'static str, at: u64| {
            github.ready(31, state);
            tend(&github, None, &g.profile, &g.repo, &boss(), at)
                .await
                .unwrap();
            listing(&g.profile, &g.repo).unwrap().pull_request.unwrap()
        };
        assert_eq!(look("ready", now + 1).await.asked.as_ref(), Some(&head));
        merge::approve(&g.profile, &g.repo, &head, &owner(), "web UI").unwrap();
        let mut frozen = g.profile.reload().unwrap();
        frozen.config.plan_merge_freeze = Some(crate::plan::Pause {
            by: "alice".into(),
            at: 1,
            from: None,
            place: None,
        });
        frozen.save().unwrap();
        assert_eq!(look("ready", now + 2).await.approved.as_ref(), Some(&head));

        let left = look("threads", now + 3).await;
        assert_eq!(left.approved, None);
        let why = left.waiting.unwrap();
        assert!(
            why.starts_with("Compaction: 1 review thread open: "),
            "{why}"
        );
        assert_eq!(look("ready", now + 4).await.approved.as_ref(), Some(&head));

        let skill = std::fs::read_to_string(g.repo.path.join(SKILL)).unwrap();
        let edited = skill.replacen("Use cents", "Always use cents", 1);
        github.moved(&merge_skill(&g, edited.trim_end()).await);
        let left = look("ready", now + 5).await;
        assert_eq!(left.approved, None);
        let why = left.waiting.unwrap();
        assert!(
            why.starts_with("Compaction: left to you: the development skill changed on the base"),
            "{why}"
        );
        assert_eq!(github.branch(&github.opened()[0].branch), Some(head));
        assert!(!github.calls().contains(&"merged #31".into()));
    }

    #[tokio::test]
    async fn a_smaller_compaction_above_target_explains_the_shortfall_and_can_be_declined() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_429).await;
        let model = Scripted::new(&[rewrite]);
        let now = 1_700_000_000;
        assert!(scheduled(&g.profile, &g.repo, now).unwrap().1);
        tend_scoped(
            &github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            Tend::All(Some(&model)),
            now,
        )
        .await
        .unwrap();
        let body = &github.opened()[0].body;
        assert!(
            body.contains("couldn't get under 80% without dropping guidance that is still true")
        );
        github.set(31, "CLOSED", "");
        tend(&github, None, &g.profile, &g.repo, &boss(), week_after(now))
            .await
            .unwrap();
        assert!(!scheduled(&g.profile, &g.repo, week_after(now)).unwrap().1);
        assert_eq!(github.opened().len(), 1);
    }

    /// What fixture lesson `n` of [`full_skill`] says before its compaction.
    fn wordy(n: usize) -> String {
        format!("Check fixture {n}. {}", "Be sure to check. ".repeat(10))
            .trim_end()
            .to_owned()
    }

    /// [`full_skill`]'s `rewrite`, with these texts for these lessons it shortens.
    fn with_texts(rewrite: &str, texts: &[(usize, String)]) -> String {
        let mut rewrite: Value = serde_json::from_str(rewrite).unwrap();
        for (n, text) in texts {
            let edit = &mut rewrite["shortened"][n - 4];
            assert_eq!(edit["lesson"], *n);
            edit["text"] = json!(text);
        }
        rewrite.to_string()
    }

    async fn compact(g: &Gathering, github: &FakeGithub, model: &Scripted) -> Result<()> {
        let scope = Tend::All(Some(model));
        let now = 1_700_000_000;
        tend_scoped(github, None, &g.profile, &g.repo, &boss(), scope, now)
            .await
            .map(|_| ())
    }

    /// A lessons pull request, #31, whose one lesson no longer fits, as its base grew by `grown`
    /// bytes from 60,000, and the model that can compact the skill.
    async fn outgrown(grown: usize) -> (Gathering, FakeGithub, Scripted, Lesson) {
        let lesson = waiting(20, LOCK, 0);
        let lessons = std::slice::from_ref(&lesson);
        let (g, github, model) = outgrown_with(grown, lessons, None).await;
        (g, github, model, lesson)
    }

    /// [`outgrown`] with these `lessons`, whose base got the line of `on_base` too.
    async fn outgrown_with(
        grown: usize,
        lessons: &[Lesson],
        on_base: Option<&Lesson>,
    ) -> (Gathering, FakeGithub, Scripted) {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 60_000, 50_000).await;
        // As after a compaction, which a small queue needn't wait for.
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.lessons = lessons.to_vec();
            store.compaction.flush_after = Some(g.merged.clone());
        })
        .unwrap();
        let model = Scripted::new(&[rewrite]);
        compact(&g, &github, &model).await.unwrap();
        let open = super::super::open_pull(&g.profile, &g.repo).unwrap();
        assert_eq!(open.unwrap().number, 31);

        let text = std::fs::read_to_string(g.repo.path.join(SKILL)).unwrap();
        let more = format!("Use `src/lib.rs`.{}", "x".repeat(grown));
        let text = text.replacen("Use `src/lib.rs`.", &more, 1);
        assert_eq!(lf_bytes(text.as_bytes()), 60_000 + grown as u64);
        let first = "- Use cents for totals.";
        let text = match on_base {
            Some(lesson) => text.replacen(first, &format!("{}\r\n{first}", line_of(lesson)), 1),
            None => text,
        };
        github.moved(&merge_skill(&g, text.strip_suffix('\n').unwrap()).await);
        (g, github, model)
    }

    /// The comments on #31 and its closes.
    fn closing_calls(github: &FakeGithub) -> (usize, usize) {
        let calls = github.calls();
        let of = |what: &str| calls.iter().filter(|call| call.starts_with(what)).count();
        (of("commented on #31"), of("closed #31"))
    }

    /// The lesson of #31, closed, waits while the next look proposes the compaction.
    async fn made_way_for_a_compaction(
        g: &Gathering,
        github: &FakeGithub,
        model: &Scripted,
        lesson: &Lesson,
    ) {
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        assert!(store.pull.is_none() && store.rejected.is_empty());
        assert_eq!(store.lessons, std::slice::from_ref(lesson));
        compact(g, github, model).await.unwrap();
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        let open = store.pull.unwrap();
        assert!(open.compaction && open.number == 32);
        assert_eq!(store.lessons, std::slice::from_ref(lesson));
    }

    /// Issue #5014: also when the base is over the limit without the lessons.
    #[tokio::test]
    async fn a_lessons_pull_request_whose_lessons_no_longer_fit_makes_way_for_a_compaction() {
        for grown in [5_530, 5_600] {
            let (g, github, model, lesson) = outgrown(grown).await;
            compact(&g, &github, &model).await.unwrap();
            assert!(model.asked().is_empty());
            assert_eq!(closing_calls(&github), (2, 1));
            made_way_for_a_compaction(&g, &github, &model, &lesson).await;
        }
    }

    /// Issue #5014: a lesson the base has already is in the skill: closing the pull request
    /// neither puts it back in the queue nor rejects it.
    #[tokio::test]
    async fn a_lesson_the_base_has_doesnt_wait_again_once_its_pull_request_makes_way() {
        let (there, other) = (waiting(20, LOCK, 0), waiting(21, CLIPPY, 0));
        for back in [&[][..], std::slice::from_ref(&other)] {
            let lessons = [std::slice::from_ref(&there), back].concat();
            let (g, github, model) = outgrown_with(5_600, &lessons, Some(&there)).await;
            let open = super::super::open_pull(&g.profile, &g.repo).unwrap();
            assert_eq!(open.unwrap().lessons, lessons);
            compact(&g, &github, &model).await.unwrap();
            assert_eq!(closing_calls(&github), (2, 1));
            let store = Store::read(&g.profile.dir, &g.repo).unwrap();
            assert!(store.pull.is_none() && store.rejected.is_empty());
            assert_eq!(store.lessons, back);
        }
    }

    /// Issue #5014: it stays the boss's open pull request, and nothing else is proposed, until
    /// GitHub closed it.
    #[tokio::test]
    async fn a_lessons_pull_request_the_boss_couldnt_close_is_closed_at_the_next_look() {
        let (g, github, model, lesson) = outgrown(5_530).await;
        github.fails_once.lock().unwrap().push("close");
        compact(&g, &github, &model).await.unwrap();
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        let open = store.pull.unwrap();
        assert_eq!((open.number, open.lessons.len()), (31, 1));
        let waiting = open.following.waiting.unwrap();
        assert!(waiting.contains("couldn't close it"), "{waiting}");
        assert!(store.lessons.is_empty() && store.rejected.is_empty());
        assert!(model.asked().is_empty() && github.opened().len() == 1);
        assert_eq!(closing_calls(&github), (2, 0));

        compact(&g, &github, &model).await.unwrap();
        assert_eq!(closing_calls(&github), (2, 1), "it says why only once");
        made_way_for_a_compaction(&g, &github, &model, &lesson).await;
    }

    /// Issue #5014: GitHub closed it though its reply was lost, so the next look finds it closed:
    /// its lessons aren't rejected, as when its owner closes it.
    #[tokio::test]
    async fn a_lessons_pull_request_whose_close_reply_was_lost_keeps_its_lessons_waiting() {
        let (g, github, model, lesson) = outgrown(5_530).await;
        *github.lose_close_reply.lock().unwrap() = true;
        compact(&g, &github, &model).await.unwrap();
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        assert_eq!(store.pull.unwrap().number, 31);

        // The look that finds it closed goes on to propose the compaction.
        compact(&g, &github, &model).await.unwrap();
        assert_eq!(closing_calls(&github), (2, 1));
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        let open = store.pull.unwrap();
        assert!(open.compaction && open.number == 32);
        assert!(store.rejected.is_empty());
        assert_eq!(store.lessons, [lesson]);
    }

    /// Issue #5014: the boss never asked GitHub to close it, as the comment that says why failed,
    /// so its owner closed it: its lessons are rejected.
    #[tokio::test]
    async fn a_lessons_pull_request_its_owner_closes_after_a_failed_explanation_is_rejected() {
        let (g, github, model, lesson) = outgrown(5_530).await;
        github.fails_once.lock().unwrap().push("closing comment");
        assert!(compact(&g, &github, &model).await.is_err());
        assert_eq!(closing_calls(&github), (1, 0), "only the size was said");
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        let over = store.pull.unwrap().following.oversize.unwrap();
        assert!(over.closing.is_some());

        github.set(31, "CLOSED", "");
        compact(&g, &github, &model).await.unwrap();
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        let rejected: Vec<&Lesson> = store.rejected.iter().map(|r| &r.lesson).collect();
        assert_eq!(rejected, [&lesson]);
        assert!(store.lessons.is_empty());
        assert_eq!(closing_calls(&github), (1, 0));
    }

    /// The skill the one open compaction proposes, once it is checked to hold each lesson that
    /// [`full_skill`]'s rewrite doesn't drop, with its evidence.
    async fn compacted_skill(g: &Gathering, github: &FakeGithub) -> String {
        let opened = github.opened();
        assert_eq!(opened.len(), 1);
        let text = skill_at(g, &opened[0].commit).await.replace("\r\n", "\n");
        assert!(text.contains("(evidence: #1 ci-1 aaaaaaa, #2 ci-1 bbbbbbb)"));
        for n in 4..54 {
            let line = text
                .lines()
                .find(|line| line.starts_with(&format!("- Check fixture {n}.")))
                .unwrap_or_else(|| panic!("lesson {n} is lost"));
            assert!(line.ends_with(&format!("(evidence: #{n} ci-1 ddddddd)")));
        }
        text
    }

    /// Issue #4732.
    #[tokio::test]
    async fn only_the_compacted_lines_that_fail_are_asked_for_again_and_the_rest_is_kept() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        let long = format!("Check fixture 4. {}", "Check again. ".repeat(30));
        let long = long.trim_end();
        let first = with_texts(&rewrite, &[(4, long.to_owned()), (5, wordy(5))]);
        // Lesson 6 passed already: a second line for it doesn't count.
        let second = json!({"shortened": [
            {"lesson": 4, "text": "Check fixture 4."},
            {"lesson": 5, "text": "Check fixture 5."},
            {"lesson": 6, "text": "Check."},
        ]});
        let model = Scripted::new(&[first, second.to_string()]);
        compact(&g, &github, &model).await.unwrap();

        let asked = model.asked();
        assert_eq!(asked.len(), 2);
        let again = &asked[1].0.prompt;
        let numbered: Vec<&str> = again.lines().filter(|l| l.starts_with('[')).collect();
        let originals =
            [4, 5].map(|n| format!("[{n}] - {} (evidence: #{n} ci-1 ddddddd)", wordy(n)));
        assert_eq!(numbered, originals, "{again}");
        let length = long.chars().count();
        assert!(again.contains(&format!("has {length} characters; the limit is 300")));
        assert!(again.contains("it wasn't shortened"), "{again}");

        let text = compacted_skill(&g, &github).await;
        assert_eq!(text.len() + 1, 52_428);
        assert!(!text.contains("Be sure to check."));
        assert!(!github.opened()[0].body.contains("original line"));
    }

    /// Issue #4732.
    #[tokio::test]
    async fn a_compacted_line_that_fails_twice_keeps_its_original_text_and_evidence() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        let first = with_texts(&rewrite, &[4, 5, 6].map(|n| (n, wordy(n))));
        // Lesson 4 fails again, 5 is missing and 6 passes.
        let second = json!({"shortened": [
            {"lesson": 4, "text": wordy(4)},
            {"lesson": 6, "text": "Check fixture 6."},
        ]});
        let model = Scripted::new(&[first, second.to_string()]);
        compact(&g, &github, &model).await.unwrap();
        assert_eq!(model.asked().len(), 2);
        let text = compacted_skill(&g, &github).await;
        assert_eq!(text.matches("Be sure to check. (evidence").count(), 2);
        for n in [4, 5] {
            let original = format!("- {} (evidence: #{n} ci-1 ddddddd)", wordy(n));
            assert!(text.lines().any(|line| line == original), "lesson {n}");
        }
        let body = &github.opened()[0].body;
        assert!(
            body.contains("2 lessons keep their original lines"),
            "{body}"
        );
    }

    /// Issue #4732.
    #[tokio::test]
    async fn an_empty_or_malformed_second_answer_loses_no_lesson() {
        for second in [
            "",
            "I can't shorten it.",
            r#"{"shortened": 4}"#,
            r#"{"shortened": [{"lesson": "four", "text": "Check."}, {"lesson": 4}, 4]}"#,
            r#"{"shortened": [{"lesson": 99, "text": "Check."}, {"lesson": 0, "text": "Do."}]}"#,
            r#"{"shortened": [{"lesson": 4, "text": "Check."}, {"lesson": 4, "text": "Do."}]}"#,
            r#"{"dropped": [{"lesson": 4, "why": "Obsolete"}]}"#,
        ] {
            let mut g = gathering().await;
            let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
            let first = with_texts(&rewrite, &[(4, wordy(4))]);
            let model = Scripted::new(&[first, second.to_owned()]);
            compact(&g, &github, &model).await.unwrap();
            assert_eq!(model.asked().len(), 2);
            let text = compacted_skill(&g, &github).await;
            assert!(text.contains(&wordy(4)), "{second}");
            assert_eq!(text.matches("Be sure to check. (evidence").count(), 1);
        }
    }

    /// Issue #4732: a compaction must end where the next one isn't due yet. Each fixture lesson
    /// that keeps its original line leaves the skill 180 bytes larger.
    #[tokio::test]
    async fn a_partial_compaction_opens_only_once_the_skill_is_back_within_the_margin() {
        for (target, opens) in [(52_502, true), (52_503, false)] {
            let mut g = gathering().await;
            let (github, rewrite) = full_skill(&mut g, 62_260, target).await;
            let failing: Vec<_> = (4..40).map(|n| (n, wordy(n))).collect();
            let model = Scripted::new(&[with_texts(&rewrite, &failing), "{}".into()]);
            let done = compact(&g, &github, &model).await;
            assert_eq!(model.asked().len(), 2);
            let after = target + 36 * 180;
            assert_eq!(over_margin(after as u64), !opens);
            if opens {
                done.unwrap();
                assert_eq!(compacted_skill(&g, &github).await.len() + 1, after);
                let body = &github.opened()[0].body;
                assert!(
                    body.contains("36 lessons keep their original lines"),
                    "{body}"
                );
                continue;
            }
            let why = line(&format!("{:#}", done.unwrap_err()));
            for part in [
                "no pull request opened",
                "shortened 14 of 53 lines",
                "kept 36 that failed",
                "from 62260 to 58983 bytes",
                "90% of its 65536 byte limit",
            ] {
                assert!(why.contains(part), "missing {part}: {why}");
            }
            assert!(github.opened().is_empty());
            let open = super::super::open_pull(&g.profile, &g.repo).unwrap();
            assert!(open.is_none());
        }
    }

    /// Tends the lessons at `now` with a model that has `answers`, none of which makes room: how
    /// many times it was asked. Only a tending that asks fails.
    async fn fail_at(g: &Gathering, github: &FakeGithub, answers: &[String], now: u64) -> usize {
        let model = Scripted::new(answers);
        let scope = Tend::All(Some(&model));
        let done = tend_scoped(github, None, &g.profile, &g.repo, &boss(), scope, now).await;
        let asked = model.asked().len();
        assert_eq!(done.is_err(), asked > 0, "at {now}: {:?}", done.err());
        asked
    }

    /// What the web UI is told of the failed compactions, at `now`.
    fn failures_at(g: &Gathering, now: u64) -> Option<CompactionFailures> {
        let listing = listing_at(&g.profile, &g.repo, now).unwrap();
        listing.compaction_failures
    }

    /// Fails `count` compactions in a row from `now`, each as soon as it may start: when the
    /// next one may.
    async fn fail_in_a_row(g: &Gathering, github: &FakeGithub, count: u32, now: u64) -> u64 {
        let mut at = now;
        for failed in 1..=count {
            assert_eq!(fail_at(g, github, &["{".into()], at).await, 1);
            let failures = failures_at(g, at).unwrap();
            assert_eq!(failures.failed, failed);
            at = failures.next_unix;
        }
        at
    }

    fn saved_lessons(g: &Gathering) -> PathBuf {
        g.profile.dir.join("repo-lessons").join("app.json")
    }

    /// Issue #4732.
    #[tokio::test]
    async fn each_failed_compaction_in_a_row_waits_longer_up_to_a_day() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_503).await;
        let kept: Vec<_> = (4..40).map(|n| (n, wordy(n))).collect();
        // Its result is still above the margin, so it counts as failed too.
        let too_large = [with_texts(&rewrite, &kept), "{}".to_owned()];
        let malformed = ["{".to_owned()];
        let mut now = 1_700_000_000;
        assert_eq!(failures_at(&g, now), None);
        for (before, hours) in [1, 2, 4, 8, 16, 24, 24].into_iter().enumerate() {
            let (answers, why) = if before % 2 == 0 {
                (&malformed[..], "didn't return a complete compaction")
            } else {
                (&too_large[..], "from 62260 to 58983 bytes")
            };
            assert_eq!(fail_at(&g, &github, answers, now).await, answers.len());
            let next = now + hours * 3600;
            let failures = failures_at(&g, now).unwrap();
            assert_eq!(failures.failed as usize, before + 1);
            assert_eq!(failures.next_unix, next, "after {} failures", before + 1);
            assert!(failures.why.contains(why), "{}", failures.why);
            assert_eq!(fail_at(&g, &github, &[], next - 1).await, 0);
            now = next;
        }
        assert!(github.opened().is_empty());
    }

    /// Issue #4732.
    #[tokio::test]
    async fn a_restart_keeps_the_failed_compactions_and_their_wait() {
        let mut g = gathering().await;
        let (github, _) = full_skill(&mut g, 62_260, 52_428).await;
        let now = 1_700_000_000;
        let next = fail_in_a_row(&g, &github, 2, now).await;
        let before = failures_at(&g, now);
        let skill = file_at(&g.repo.path, &g.merged, SKILL).await.unwrap();
        let saved: Value =
            serde_json::from_slice(&std::fs::read(saved_lessons(&g)).unwrap()).unwrap();
        let version = sha256_hex(skill.replace("\r\n", "\n").as_bytes());
        assert_eq!(saved["compaction"]["tried"]["skill"], version);

        g.profile = g.profile.reload().unwrap();
        assert_eq!(failures_at(&g, now), before);
        assert_eq!(fail_at(&g, &github, &[], next - 1).await, 0);
        assert_eq!(fail_at(&g, &github, &["{".into()], next).await, 1);
        let after = failures_at(&g, next).unwrap();
        assert_eq!((after.failed, after.next_unix), (3, next + 4 * 3600));
    }

    /// Issue #4732.
    #[tokio::test]
    async fn state_from_before_failures_were_counted_loads_and_keeps_its_wait() {
        let mut g = gathering().await;
        let (github, _) = full_skill(&mut g, 62_260, 52_428).await;
        let now = 1_700_000_000;
        let next = fail_in_a_row(&g, &github, 1, now).await;
        let path = saved_lessons(&g);
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let state = saved["compaction"].as_object_mut().unwrap();
        assert!(state.remove("tried").is_some());
        std::fs::write(&path, saved.to_string()).unwrap();

        assert_eq!(failures_at(&g, now), None);
        assert_eq!(fail_at(&g, &github, &[], next - 1).await, 0);
        fail_in_a_row(&g, &github, 1, next).await;
    }

    /// Issue #4732.
    #[tokio::test]
    async fn a_changed_skill_on_the_linked_branch_ends_the_wait_and_the_count() {
        let mut g = gathering().await;
        let (github, _) = full_skill(&mut g, 62_260, 52_428).await;
        let started = 1_700_000_000;
        let next = fail_in_a_row(&g, &github, 4, started).await;
        let last = next - 8 * 3600;
        let text = std::fs::read_to_string(g.repo.path.join(SKILL)).unwrap();

        // Another change on the branch leaves the skill, so the wait, as it was.
        std::fs::write(g.repo.path.join("notes.md"), "Notes\n").unwrap();
        let commit = merge_skill(&g, text.strip_suffix('\n').unwrap()).await;
        github.moved(&commit);
        let before = failures_at(&g, last);
        assert!(scheduled(&g.profile, &g.repo, last + 3600).unwrap().1);
        assert_eq!(fail_at(&g, &github, &[], last + 3600).await, 0);
        assert_eq!(failures_at(&g, last), before);

        // It looks at most once an hour.
        let edited = text.replacen("Use cents", "Use  cents", 1);
        let commit = merge_skill(&g, edited.strip_suffix('\n').unwrap()).await;
        github.moved(&commit);
        assert!(!scheduled(&g.profile, &g.repo, last + 7199).unwrap().1);
        assert_eq!(fail_at(&g, &github, &[], last + 7199).await, 0);
        let changed = last + 7200;
        assert_eq!(fail_at(&g, &github, &["{".into()], changed).await, 1);
        let failures = failures_at(&g, changed).unwrap();
        assert_eq!((failures.failed, failures.next_unix), (1, changed + 3600));
    }

    /// Issue #4732.
    #[tokio::test]
    async fn a_compaction_that_succeeds_forgets_the_failed_ones() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        let next = fail_in_a_row(&g, &github, 2, 1_700_000_000).await;
        open_rewrite(&g, &github, rewrite, next).await;
        assert_eq!(failures_at(&g, next), None);
        let compaction = Store::read(&g.profile.dir, &g.repo).unwrap().compaction;
        assert_eq!(compaction.failures(), None);
        assert_eq!(compaction.retry_at, 0);
    }

    /// #4732: a failed compaction holds back no lesson that still fits: its lessons pull request
    /// opens in the same look, or later in the wait for the next attempt. One that doesn't fit
    /// waits on, and nothing is said of it at each look.
    #[tokio::test]
    async fn a_failed_compaction_holds_back_no_lesson_that_still_fits() {
        for same_look in [true, false] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            // Room for one of LOCK and WINDOWS but not both.
            let (github, _) = full_skill(&mut g, 65_400, 52_428).await;
            let at = if same_look { now } else { now + 60 };
            if !same_look {
                fail_in_a_row(&g, &github, 1, now).await;
            }
            Store::update(&g.profile.dir, &g.repo, |store| {
                store.lessons = vec![waiting(1, LOCK, at - WEEK), waiting(2, WINDOWS, at - WEEK)];
            })
            .unwrap();
            let look = async |answers: &[String], at| {
                let model = Scripted::new(answers);
                let scope = Tend::All(Some(&model));
                let done =
                    tend_scoped(&github, None, &g.profile, &g.repo, &boss(), scope, at).await;
                (done.unwrap().0.join("; "), model.asked().len())
            };
            let malformed = ["{".to_owned()];
            let answers = if same_look { &malformed[..] } else { &[] };
            let (said, asked) = look(answers, at).await;
            assert_eq!(asked, answers.len(), "{said}");
            let failed = said.contains("didn't return a complete compaction");
            assert_eq!(failed, same_look, "{said}");
            assert!(said.contains("it adds 1 development lesson"), "{said}");
            let opened = github.opened();
            assert_eq!(opened.len(), 1);
            let proposed = skill_at(&g, &opened[0].commit).await;
            assert!(proposed.contains(LOCK) && !proposed.contains(WINDOWS));
            let store = Store::read(&g.profile.dir, &g.repo).unwrap();
            assert_eq!(store.lessons, [waiting(2, WINDOWS, at - WEEK)]);
            assert_eq!(store.compaction.failures().unwrap().failed, 1);

            let long = format!("{}{WINDOWS}", "Check the whole report. ".repeat(20));
            Store::update(&g.profile.dir, &g.repo, |store| {
                store.pull = None;
                store.lessons = vec![waiting(2, &long, at - WEEK)];
            })
            .unwrap();
            assert_eq!(look(&[], at + 1).await, (String::new(), 0));
            assert_eq!(github.opened().len(), 1);
            assert_eq!(lessons(&g.profile, &g.repo).unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn an_open_compaction_queues_even_lessons_that_only_fit_after_it_merges() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
        let now = 1_700_000_000;
        let model = Scripted::new(&[rewrite]);
        tend_scoped(
            &github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            Tend::All(Some(&model)),
            now,
        )
        .await
        .unwrap();
        let said = learn(&g, &github, 12, &[FIXTURES, LOCK], now + 1).await;
        assert!(said[0].contains("kept 2"), "{said:?}");
        assert!(!said[0].contains("Refused"), "{said:?}");
        assert_eq!(lessons(&g.profile, &g.repo).unwrap().len(), 2);
        assert_eq!(github.opened().len(), 1);
        let compacted = github.opened()[0].commit.clone();
        github.set(31, "MERGED", &compacted);
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 2)
            .await
            .unwrap();
        assert_eq!(github.opened().len(), 1);
        assert_eq!(lessons(&g.profile, &g.repo).unwrap().len(), 2);
        github.moved(&compacted);
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 3)
            .await
            .unwrap();
        let opened = github.opened();
        assert_eq!(opened.len(), 2);
        let next = &opened[1];
        assert_eq!(
            run_git(&g.repo.path, &["rev-parse", &format!("{}^", next.commit)]).await,
            compacted
        );
        let text = skill_at(&g, &next.commit).await;
        assert!(text.contains(FIXTURES) && text.contains(LOCK));
        assert!(!next.body.contains("Warning"));
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_compaction_flushes_even_the_last_small_batch_of_waiting_lessons() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        let now = 1_700_000_000;
        let model = Scripted::new(&[rewrite]);
        let run = merged_run(&g.plan, &"b".repeat(40));
        after_run(Some(&model), &github, &g.profile, &[], &run, now, &|_| {})
            .await
            .unwrap();
        Store::update(&g.profile.dir, &g.repo, |store| {
            for n in 1..=21 {
                store
                    .lessons
                    .push(waiting(n, &format!("Regenerate fixture{n}."), now));
            }
        })
        .unwrap();
        for i in 0..2 {
            let commit = &github.opened()[i].commit;
            github.set(31 + i as u64, "MERGED", commit);
            github.moved(commit);
            tend(
                &github,
                None,
                &g.profile,
                &g.repo,
                &boss(),
                now + i as u64 + 1,
            )
            .await
            .unwrap();
        }
        let opened = github.opened();
        assert_eq!(opened.len(), 3);
        let final_text = skill_at(&g, &opened[2].commit).await;
        assert!(final_text.contains("fixture1.") && final_text.contains("fixture21."));
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_lost_compaction_reply_recovers_the_checked_head_for_owner_approval() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let github = lose_compaction_reply(&mut g, now).await;
        let pull = &github.opened()[0];
        let retry = now + 3600;
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), retry)
            .await
            .unwrap();
        assert_eq!(github.opened().len(), 1);
        assert!(!said.join(" ").contains("already open on GitHub"));
        let recovered = super::super::open_pull(&g.profile, &g.repo)
            .unwrap()
            .unwrap();
        assert!(recovered.compaction);
        assert_eq!(recovered.commit, pull.commit);
        assert_eq!(recovered.following, Following::opened());

        // The missing create reply also meant the boss hadn't applied the labels.
        github.ready(31, "ready");
        for at in [retry + 1, retry + 2] {
            tend(&github, None, &g.profile, &g.repo, &boss(), at)
                .await
                .unwrap();
        }
        assert_eq!(github.opened()[0].labels, ["windows"]);
        let open = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        assert_eq!(open.asked.as_ref(), Some(&pull.commit));
        assert!(!open.can_decline);
        assert!(
            decline_with(&github, &g.profile, &g.repo, &open.url, &owner())
                .await
                .unwrap()
                .is_none()
        );
        assert!(!github.calls().contains(&"merged #31".into()));
        merge::approve(&g.profile, &g.repo, &pull.commit, &owner(), "web UI").unwrap();
    }

    async fn lose_compaction_reply(g: &mut Gathering, now: u64) -> FakeGithub {
        let (github, rewrite) = full_skill(g, 62_260, 52_428).await;
        lose_reply(g, &github, rewrite, now).await;
        github
    }

    async fn lose_reply(g: &Gathering, github: &FakeGithub, rewrite: String, now: u64) {
        let model = Scripted::new(&[rewrite]);
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.merge = MergeMode::Auto
        })
        .unwrap();
        let before = github.opened().len();
        *github.lose_open_reply.lock().unwrap() = true;
        let error = tend_scoped(
            github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            Tend::All(Some(&model)),
            now,
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "lost create reply");
        assert!(
            super::super::open_pull(&g.profile, &g.repo)
                .unwrap()
                .is_none()
        );
        assert_eq!(github.opened().len(), before + 1);
    }

    #[tokio::test]
    async fn a_stale_checkout_does_not_lose_the_compaction_of_the_fetched_skill() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        let input = file_at(&g.repo.path, &g.merged, SKILL).await.unwrap();
        // A gathering sees the full skill on GitHub, not the older reading copy.
        std::fs::write(g.repo.path.join(SKILL), "Short skill\n").unwrap();
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.compaction.observe(&input)
        })
        .unwrap();
        lose_reply(&g, &github, rewrite, now).await;
        // A late gathering from an older merge no longer sees a full skill.
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.compaction.observe("Short skill\n")
        })
        .unwrap();
        let retry = now + 3600;
        assert!(scheduled(&g.profile, &g.repo, retry).unwrap().1);
        tend(&github, None, &g.profile, &g.repo, &boss(), retry)
            .await
            .unwrap();
        let open = super::super::open_pull(&g.profile, &g.repo)
            .unwrap()
            .unwrap();
        assert_eq!(open.commit, github.opened()[0].commit);
    }

    #[tokio::test]
    async fn recovery_asks_for_the_matching_head_even_when_a_foreign_compaction_is_listed_first() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let github = lose_compaction_reply(&mut g, now).await;
        let pull = &github.opened()[0];
        // The commit changed but the checked skill did not.
        let tree = format!("{}^{{tree}}", pull.commit);
        let head = run_git(
            &g.repo.path,
            &[
                "commit-tree",
                &tree,
                "-p",
                &pull.commit,
                "-m",
                "Keep rewrite",
            ],
        )
        .await;
        github.pushed_by_other(&pull.branch, &head);
        let other = format!("{}-other", pull.branch);
        github.push(&g.repo, &g.merged, &other).await.unwrap();
        github.open(&g.repo, &other, "Other", "").await.unwrap();
        github.opened.lock().unwrap().reverse();
        github.ready(31, "ready");
        for at in [now + 3600, now + 3601, now + 3602] {
            tend(&github, None, &g.profile, &g.repo, &boss(), at)
                .await
                .unwrap();
        }
        let open = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        assert_eq!(open.number, 31);
        assert_eq!(open.asked.as_ref(), Some(&head));
        assert!(merge::approve(&g.profile, &g.repo, &pull.commit, &owner(), "web UI").is_err());
    }

    #[tokio::test]
    async fn recovery_prefers_the_recorded_branch_over_another_with_the_same_rewrite() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let github = lose_compaction_reply(&mut g, now).await;
        let pull = &github.opened()[0];
        let other = format!("{}-other", pull.branch);
        github.push(&g.repo, &pull.commit, &other).await.unwrap();
        github.open(&g.repo, &other, "Other", "").await.unwrap();
        github.opened.lock().unwrap().reverse();
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 1)
            .await
            .unwrap();
        let open = super::super::open_pull(&g.profile, &g.repo)
            .unwrap()
            .unwrap();
        assert_eq!((open.number, &open.branch), (31, &pull.branch));
        assert_eq!(open.commit, pull.commit);
    }

    #[tokio::test]
    async fn an_earlier_pull_on_the_same_branch_is_not_taken_for_the_lost_compaction() {
        for arrived in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
            // Before this boss had any record, a compaction of the same skill opened and closed.
            let input = file_at(&g.repo.path, &g.merged, SKILL).await.unwrap();
            let branch = Store::default().compaction.branch(&input);
            github.push(&g.repo, &g.merged, &branch).await.unwrap();
            github.open(&g.repo, &branch, "Earlier", "").await.unwrap();
            github.closed_at(31, "2023-11-14T22:13:20Z");
            lose_reply(&g, &github, rewrite, now).await;
            assert_eq!(github.opened()[1].branch, branch);
            github.closed_at(32, "2023-11-14T22:13:20Z");
            if !arrived {
                github.opened.lock().unwrap().pop();
            }
            check_decline(&github, &g.profile, &g.repo, now + 1, &mut Vec::new())
                .await
                .unwrap();
            let asked = github.calls();
            assert!(!asked.contains(&"asked about #31".into()));
            assert_eq!(asked.contains(&"asked about #32".into()), arrived);
            let store = Store::read(&g.profile.dir, &g.repo).unwrap();
            assert_eq!(store.compaction.is_opening(), !arrived);
            assert_eq!(store.compaction.waiting(now + 1), arrived);
        }
    }

    #[tokio::test]
    async fn gathering_waits_for_a_compaction_being_opened_before_settling_it() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let github = lose_compaction_reply(&mut g, now).await;
        let tending = tending(&g.profile, &g.repo).await;
        let calls = github.calls();
        let mut said = Vec::new();
        let mut check = Box::pin(check_decline(
            &github,
            &g.profile,
            &g.repo,
            now + 1,
            &mut said,
        ));
        let wait = std::time::Duration::from_millis(50);
        assert!(tokio::time::timeout(wait, &mut check).await.is_err());
        assert_eq!(github.calls(), calls);
        drop(tending);
        check.await.unwrap();
        assert!(said[0].contains("Recovered"), "{said:?}");
    }

    #[tokio::test]
    async fn gathering_does_not_wait_for_another_repositorys_tending() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let github = lose_compaction_reply(&mut g, now).await;
        let other = Repo {
            slug: "acme/other".into(),
            ..g.repo.clone()
        };
        let _tending = tending(&g.profile, &other).await;
        let mut said = Vec::new();
        let check = check_decline(&github, &g.profile, &g.repo, now + 1, &mut said);
        let wait = std::time::Duration::from_secs(60);
        tokio::time::timeout(wait, check).await.unwrap().unwrap();
        assert!(said[0].contains("Recovered"), "{said:?}");
    }

    #[tokio::test]
    async fn a_lost_compaction_with_no_common_ancestor_can_be_declined() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let github = lose_compaction_reply(&mut g, now).await;
        let head = github.opened()[0].commit.clone();
        let tree = format!("{}^{{tree}}", g.merged);
        let base = run_git(&g.repo.path, &["commit-tree", &tree, "-m", "Rewritten"]).await;
        github.moved(&base);
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 1)
            .await
            .unwrap();
        let open = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        assert!(open.number == 31 && open.can_decline);
        // Only unrelated histories are an answer: a commit Git doesn't have stays an error.
        let missing = "f".repeat(40);
        let unknown = merge::common_ancestor(&g.repo, &head, &missing).await;
        assert!(unknown.is_err(), "{unknown:?}");
    }

    #[tokio::test]
    async fn a_reopened_earlier_pull_does_not_hide_that_the_lost_compaction_was_declined() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
        let input = file_at(&g.repo.path, &g.merged, SKILL).await.unwrap();
        let branch = Store::default().compaction.branch(&input);
        github.push(&g.repo, &g.merged, &branch).await.unwrap();
        github.open(&g.repo, &branch, "Earlier", "").await.unwrap();
        github.closed_at(31, "2023-11-14T22:13:20Z");
        lose_reply(&g, &github, rewrite, now).await;
        github.closed_at(32, "2023-11-14T22:13:20Z");
        github.set(31, "OPEN", "");
        let mut said = Vec::new();
        check_decline(&github, &g.profile, &g.repo, now + 1, &mut said)
            .await
            .unwrap();
        assert!(said[0].contains("2023-11-21 22:13:20 UTC"), "{said:?}");
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        assert!(store.compaction.waiting(now + 1));
        // Both have the same branch, which is at the commit the boss pushed for #32.
        let open = store.pull.unwrap();
        assert_eq!(
            (open.number, open.commit),
            (31, github.opened()[1].commit.clone())
        );
    }

    /// The boss opens compaction #31 of a full skill: GitHub, and the commit it pushed.
    async fn opened_compaction(g: &mut Gathering, now: u64) -> (FakeGithub, String) {
        let (github, rewrite) = full_skill(g, 62_260, 52_428).await;
        let commit = open_rewrite(g, &github, rewrite, now).await;
        (github, commit)
    }

    /// The boss opens the compaction its model answers as `rewrite`: the commit it pushed.
    async fn open_rewrite(g: &Gathering, github: &FakeGithub, rewrite: String, now: u64) -> String {
        let run = merged_run(&g.plan, &"b".repeat(40));
        let model = Scripted::new(&[rewrite]);
        after_run(Some(&model), github, &g.profile, &[], &run, now, &|_| {})
            .await
            .unwrap();
        github.opened()[0].commit.clone()
    }

    /// The store as one that lost the compaction's commit has it, or, when `pushed` goes too,
    /// as one from before the boss saved the commit it pushed.
    fn lose_commit(g: &Gathering, pushed: bool) {
        Store::update(&g.profile.dir, &g.repo, |store| {
            let pull = store.pull.as_mut().unwrap();
            pull.commit = String::new();
            pull.following = Following::opened();
            if pushed {
                let mut state = serde_json::to_value(&store.compaction).unwrap();
                assert!(state.as_object_mut().unwrap().remove("pushed").is_some());
                store.compaction = serde_json::from_value(state).unwrap();
            }
        })
        .unwrap();
    }

    /// Compaction #31's branch, at `commit`, is `branch` instead.
    async fn rename_branch(g: &Gathering, github: &FakeGithub, commit: &str, branch: &str) {
        github.push(&g.repo, commit, branch).await.unwrap();
        github.opened.lock().unwrap()[0].branch = branch.to_owned();
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.pull.as_mut().unwrap().branch = branch.to_owned();
        })
        .unwrap();
    }

    /// The GitHub that stands in for each web UI test's boss, by its profile's folder.
    static STAND_INS: LazyLock<Mutex<BTreeMap<PathBuf, Arc<FakeGithub>>>> =
        LazyLock::new(Default::default);

    pub(super) fn stand_in(profile: &Profile) -> Option<Arc<dyn Github>> {
        let github = STAND_INS.lock().unwrap().get(&profile.dir)?.clone();
        Some(github)
    }

    /// The agent of `g` looks at its repository's lessons after a plan that merged nothing.
    async fn look_after_run(g: &Gathering, github: &FakeGithub, model: &Scripted, now: u64) {
        let run = merged_run(&g.plan, &"b".repeat(40));
        after_run(Some(model), github, &g.profile, &[], &run, now, &|_| {})
            .await
            .unwrap();
    }

    /// Worker `g` asks its connected boss, whose profile is `boss`'s: what the boss tends now.
    fn asks(g: &Gathering, boss: &Gathering) {
        let boss = boss.profile.clone();
        let tends = move |repo: &str| {
            let mut tended = super::super::Tended::default();
            tended.look(&boss).iter().any(|tended| tended == repo)
        };
        super::super::ask_boss(&g.profile, Arc::new(tends));
    }

    /// #4732: an agent that only has the repository linked, with a skill past the margin, runs
    /// no model and asks GitHub nothing: after a plan, at the web UI's looks, or though another
    /// boss's compaction is recorded as open.
    #[tokio::test]
    async fn an_agent_that_never_gathered_leaves_a_full_skill_without_a_model_or_github() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        gathers(&g, &[]);
        let github = Arc::new(github);
        let stand_in = (g.profile.dir.clone(), github.clone());
        STAND_INS.lock().unwrap().extend([stand_in]);
        let model = Scripted::new(&[rewrite]);
        let workers = FakeWorkers::with(&["laptop"]);
        let foreign = LessonsPull {
            number: 40,
            url: "https://github.com/acme/app/pull/40".into(),
            branch: format!("{BRANCH}compact-other-0"),
            file: SKILL.into(),
            base: g.merged.clone(),
            labels: Vec::new(),
            at_unix: now,
            lessons: Vec::new(),
            compaction: true,
            size_warning: String::new(),
            commit: String::new(),
            following: Following::opened(),
            repair: None,
            rewritten: Vec::new(),
            opened_by: None,
            left_to: None,
            on_ask: false,
        };
        for pull in [None, Some(foreign)] {
            let number = pull.as_ref().map(|pull| pull.number);
            Store::update(&g.profile.dir, &g.repo, |store| store.pull = pull).unwrap();
            assert_eq!(scheduled(&g.profile, &g.repo, now).unwrap(), (None, false));
            look_after_run(&g, &github, &model, now).await;
            let (by, all) = (boss(), Tend::All(Some(&model)));
            tend_scoped(&*github, None, &g.profile, &g.repo, &by, all, now)
                .await
                .unwrap();
            tend_scheduled(&g.profile, &g.repo, &by, &workers, number)
                .await
                .unwrap();
        }
        assert_eq!(github.calls(), Vec::<String>::new());
        assert_eq!(*github.searches.lock().unwrap(), 0);
        assert!(model.asked().is_empty());
    }

    /// #4732: gathering from its first pull request makes an agent tend the repository, though
    /// the model finds no lesson in it: it compacts the full skill.
    #[tokio::test]
    async fn an_agent_compacts_a_full_skill_once_it_gathers_lessons() {
        for texts in [&[LOCK][..], &[]] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
            gathers(&g, &[]);
            learn_with(&g, &github, 12, texts, now, Some(rewrite)).await;
            assert_eq!(github.opened().len(), 1, "{texts:?}");
            assert!(github.opened()[0].title.starts_with("Compact "));
        }
    }

    /// #4732: an agent that gathered nothing still follows the compaction it opened itself until
    /// it merges, and then starts nothing more.
    #[tokio::test]
    async fn an_agent_that_never_gathered_follows_its_own_open_pull_request_to_its_end() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = opened_compaction(&mut g, now).await;
        gathers(&g, &[]);
        let (pull, draft) = scheduled(&g.profile, &g.repo, now).unwrap();
        assert_eq!((pull.unwrap().number, draft), (31, false));
        github.ready(31, "ready");
        let model = Scripted::new(&[]);
        look_after_run(&g, &github, &model, now + 1).await;
        assert_eq!(compaction_row(&g).asked.as_ref(), Some(&commit));
        merge::approve(&g.profile, &g.repo, &commit, &owner(), "web UI").unwrap();
        look_after_run(&g, &github, &model, now + 2).await;
        assert!(github.calls().contains(&"merged #31".into()));
        assert!(listing(&g.profile, &g.repo).unwrap().pull_request.is_none());

        let asked = github.calls().len();
        look_after_run(&g, &github, &model, week_after(now)).await;
        assert_eq!(github.calls().len(), asked);
    }

    /// #4732: while its connected boss says it tends the repository, a worker drafts no
    /// compaction of a full skill. It still proposes the lesson that waits there and follows
    /// that pull request until it merges. It compacts once the boss no longer says so.
    #[tokio::test]
    async fn a_worker_leaves_compaction_to_its_boss_and_proposes_its_own_lessons() {
        let (mut g, at_boss) = (gathering().await, gathering().await);
        let now = 1_700_000_000;
        let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        gathers(&at_boss, &[9]);
        asks(&g, &at_boss);
        let model = Scripted::new(&[rewrite]);
        look_after_run(&g, &github, &model, now).await;
        assert_eq!(scheduled(&g.profile, &g.repo, now).unwrap(), (None, false));
        assert_eq!(github.calls(), Vec::<String>::new());
        assert_eq!(*github.searches.lock().unwrap(), 0);

        Store::update(&g.profile.dir, &g.repo, |store| {
            store.lessons.push(waiting(1, FIXTURES, now - WEEK))
        })
        .unwrap();
        look_after_run(&g, &github, &model, now + 1).await;
        let opened = github.opened();
        assert_eq!(opened.len(), 1);
        assert!(opened[0].title.starts_with("Add 1 development lesson "));
        let proposed = skill_at(&g, &opened[0].commit).await;
        assert!(proposed.contains(FIXTURES) && proposed.contains("old.c"));
        github.set(31, "MERGED", &opened[0].commit);
        github.moved(&merge_skill(&g, &proposed).await);
        look_after_run(&g, &github, &model, now + 2).await;
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        assert!(store.pull.is_none() && store.lessons.is_empty() && store.rejected.is_empty());
        assert_eq!(github.opened().len(), 1);
        assert!(model.asked().is_empty());

        set_on(&at_boss.profile, &at_boss.repo, false, &owner(), "web UI").unwrap();
        look_after_run(&g, &github, &model, now + 3).await;
        assert_eq!(model.asked().len(), 1);
        let opened = github.opened();
        assert!(opened[1].title.starts_with("Compact "), "{opened:?}");
    }

    /// #4732: a worker's boss begins to tend the repository during the first or second model call
    /// of its compaction: the worker asks the model no more and opens no compaction, but still
    /// proposes the lesson that waits.
    #[tokio::test]
    async fn a_boss_that_tends_during_a_model_call_gets_the_compaction_its_worker_drafted() {
        for (fails, calls) in [(true, 1), (true, 2), (false, 1)] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
            Store::update(&g.profile.dir, &g.repo, |store| {
                store.lessons.push(waiting(1, FIXTURES, now - WEEK))
            })
            .unwrap();
            let first = if fails {
                with_texts(&rewrite, &[(4, wordy(4))])
            } else {
                rewrite
            };
            let model = Arc::new(Scripted::new(&[first, "{}".into()]));
            let asked = model.clone();
            let tends = move |_: &str| asked.asked().len() >= calls;
            super::super::ask_boss(&g.profile, Arc::new(tends));
            look_after_run(&g, &github, &model, now).await;
            assert_eq!(model.asked().len(), calls);
            let opened = github.opened();
            assert_eq!(opened.len(), 1, "{opened:?}");
            assert!(opened[0].title.starts_with("Add 1 development lesson "));
            let proposed = skill_at(&g, &opened[0].commit).await;
            assert!(proposed.contains(FIXTURES) && proposed.contains(&wordy(5)));
        }
    }

    /// #4732: a worker whose own compactions failed doesn't try again while its connected boss
    /// tends the repository: it looks for nothing without a lesson, and its web UI promises no
    /// next attempt. A boss that only has the repository linked makes no room, so there the
    /// worker tries again. Its own lesson, which fits, waits for neither.
    #[tokio::test]
    async fn a_workers_failed_compactions_hold_back_no_lesson_while_its_boss_makes_the_room() {
        for tends in [false, true] {
            let (mut g, at_boss) = (gathering().await, gathering().await);
            let (github, _) = full_skill(&mut g, 62_260, 52_428).await;
            let next = fail_in_a_row(&g, &github, 4, 1_700_000_000).await;
            asks(&g, &at_boss);
            if tends {
                gathers(&at_boss, &[9]);
            }
            // An hour after the last one, when it would look whether the skill has changed.
            let now = next - 7 * 3600;
            let looks = scheduled(&g.profile, &g.repo, now).unwrap();
            assert_eq!(looks, (None, !tends));
            assert_eq!(failures_at(&g, now).is_none(), tends);

            Store::update(&g.profile.dir, &g.repo, |store| {
                store.lessons.push(waiting(1, FIXTURES, now - WEEK))
            })
            .unwrap();
            let model = Scripted::new(&[]);
            look_after_run(&g, &github, &model, now).await;
            let opened = github.opened();
            assert_eq!(opened.len(), 1, "{opened:?}");
            for pull in opened {
                assert!(pull.title.starts_with("Add 1 development lesson "));
            }
            assert!(model.asked().is_empty());
        }
    }

    /// #4732: a worker compacts the full skill itself while its boss only has the repository
    /// linked, has its lessons off, tends one of the same name on another host, or is away.
    #[tokio::test]
    async fn a_worker_compacts_when_its_boss_does_not_tend_the_repository() {
        for boss_is in ["linked", "off", "elsewhere", "away"] {
            let (mut g, at_boss) = (gathering().await, gathering().await);
            let now = 1_700_000_000;
            let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
            asks(&g, &at_boss);
            match boss_is {
                "off" => {
                    gathers(&at_boss, &[9]);
                    let (profile, repo) = (&at_boss.profile, &at_boss.repo);
                    set_on(profile, repo, false, &owner(), "web UI").unwrap();
                }
                "elsewhere" => {
                    let mut repos = RepoStore::load(&at_boss.profile.repos_path()).unwrap();
                    repos.repos[0].host = "github.example.com".into();
                    repos.save(&at_boss.profile.repos_path()).unwrap();
                    Store::update(&at_boss.profile.dir, &repos.repos[0], |store| {
                        store.gathered.push(9)
                    })
                    .unwrap();
                    let mut tended = super::super::Tended::default();
                    let said = tended.look(&at_boss.profile);
                    assert_eq!(said, ["github.example.com/acme/app"]);
                }
                "away" => {
                    gathers(&at_boss, &[9]);
                    super::super::ask_boss(&g.profile, Arc::new(|_| false));
                }
                _ => {}
            }
            assert!(scheduled(&g.profile, &g.repo, now).unwrap().1, "{boss_is}");
            let model = Scripted::new(&[rewrite]);
            look_after_run(&g, &github, &model, now).await;
            assert_eq!(model.asked().len(), 1, "{boss_is}");
            assert!(github.opened()[0].title.starts_with("Compact "));
        }
    }

    /// A compaction that a web UI test's boss only watches, with its repository's clone.
    pub(crate) struct Watched {
        _g: Gathering,
        pub(crate) repo: Repo,
        pub(crate) url: String,
        /// The commit its branch is at on GitHub.
        pub(crate) head: String,
    }

    /// Gives the boss of `profile` the open compaction #31 of acme/app to watch, on a GitHub
    /// that stands in for it (#4460): someone pushed to its branch, which is this boss's when
    /// `own` and another boss's otherwise.
    pub(crate) async fn watched_compaction(profile: &Profile, own: bool) -> Watched {
        let mut g = gathering().await;
        let now = crate::runs::unix_now();
        let (github, _) = opened_compaction(&mut g, now).await;
        lose_commit(&g, false);
        let head = reword_compaction(&g, &github, "Check the tenth fixture.").await;
        if !own {
            let branch = format!("{BRANCH}compact-0000000000000000-0");
            rename_branch(&g, &github, &head, &branch).await;
        }
        tend(&github, None, &g.profile, &g.repo, &boss(), now)
            .await
            .unwrap();
        STAND_INS
            .lock()
            .unwrap()
            .insert(profile.dir.clone(), Arc::new(github));
        let saved = |dir: &Path| dir.join("repo-lessons").join("app.json");
        std::fs::create_dir_all(profile.dir.join("repo-lessons")).unwrap();
        std::fs::copy(saved(&g.profile.dir), saved(&profile.dir)).unwrap();
        std::fs::copy(g.profile.repos_path(), profile.repos_path()).unwrap();
        Watched {
            repo: g.repo.clone(),
            url: compaction_row(&g).url,
            head,
            _g: g,
        }
    }

    fn compaction_row(g: &Gathering) -> OpenPull {
        listing(&g.profile, &g.repo).unwrap().pull_request.unwrap()
    }

    fn recorded_commit(g: &Gathering) -> String {
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        store.pull.unwrap().commit
    }

    /// Someone pushes a commit to compaction #31's branch that words one lesson as `text`: its
    /// new head.
    async fn reword_compaction(g: &Gathering, github: &FakeGithub, text: &str) -> String {
        reword_line(g, github, "Check fixture 10.", text).await
    }

    /// As [`reword_compaction`], for the lesson that says `from`.
    async fn reword_line(g: &Gathering, github: &FakeGithub, from: &str, text: &str) -> String {
        let branch = github.opened()[0].branch.clone();
        let head = github.branch(&branch).unwrap();
        let skill = file_at(&g.repo.path, &head, SKILL).await.unwrap();
        let reworded = skill.replace(from, text);
        assert_ne!(reworded, skill);
        let head = commit_file(&g.profile, &g.repo, &head, SKILL, &reworded, "Reword")
            .await
            .unwrap();
        github.pushed_by_other(&branch, &head);
        head
    }

    /// #4460: the boss records the commit it pushed when it opens a compaction and keeps it
    /// through later looks, so a review thread or a failed check gets a repair round, and the
    /// repaired head merges once its owner approves it.
    #[tokio::test]
    async fn an_opened_compaction_keeps_its_commit_and_gets_repairs_then_merges_once_approved() {
        for needs in ["threads", "ci"] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = opened_compaction(&mut g, now).await;
            assert_eq!(recorded_commit(&g), commit);
            let workers = FakeWorkers::with(&["laptop"]);
            let look = async |at| {
                let by = boss();
                let mode = MergeMode::Ask;
                tend_with(&github, Some(&workers), &g.profile, &g.repo, &by, mode, at)
                    .await
                    .unwrap()
            };
            github.ready(31, "checking");
            look(now + 1).await;
            assert_eq!(recorded_commit(&g), commit);
            assert!(workers.sent().is_empty());

            if needs == "ci" {
                github.ci_fails(31, &["test"]);
            } else {
                github.ready(31, needs);
            }
            look(now + 2).await;
            assert_eq!(
                workers.sent(),
                [("laptop".to_owned(), 1, None, commit.clone())],
                "{needs}"
            );
            let (ask, _) = workers.requests.lock().unwrap()[0].clone();
            let sent = ask.lessons.unwrap().lessons;
            assert_eq!(sent.len(), 51, "the lines the compaction rewrote");

            let fixed = reword_compaction(&g, &github, "Check the tenth fixture.").await;
            repair::ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 3).unwrap();
            github.ready(31, "ready");
            look(now + 4).await;
            let row = compaction_row(&g);
            assert_eq!(row.asked.as_ref(), Some(&fixed), "{:?}", row.waiting);
            assert_eq!(recorded_commit(&g), fixed);
            assert!(!github.calls().contains(&"merged #31".into()));
            merge::approve(&g.profile, &g.repo, &fixed, &owner(), "web UI").unwrap();
            look(now + 5).await;
            assert!(github.calls().contains(&"merged #31".into()));
        }
    }

    /// The boss looks at compaction #31 at `now`, with `workers` to repair it.
    async fn look_with(g: &Gathering, github: &FakeGithub, workers: &FakeWorkers, now: u64) {
        let (by, mode) = (boss(), MergeMode::Ask);
        tend_with(github, Some(workers), &g.profile, &g.repo, &by, mode, now)
            .await
            .unwrap();
    }

    /// The boss sent round 1 of compaction #31's repair to `workers` at `now`, for a review
    /// thread.
    async fn repairing(g: &Gathering, github: &FakeGithub, workers: &FakeWorkers, now: u64) {
        github.ready(31, "threads");
        look_with(g, github, workers, now).await;
        assert_eq!(workers.sent().len(), 1);
    }

    fn repair_state(g: &Gathering) -> repair::RepairState {
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        store.pull.unwrap().repair.unwrap().state
    }

    /// #4460: a round pushes and ends while the boss reads GitHub, which then starts the next
    /// round in the same look: that round may change the lines as the one before it left them.
    #[tokio::test]
    async fn a_round_that_ends_while_the_boss_looks_leaves_the_next_the_lines_it_pushed() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, _) = opened_compaction(&mut g, now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        repairing(&g, &github, &workers, now + 1).await;
        let fixed = reword_compaction(&g, &github, "Check the tenth fixture.").await;
        let (profile, repo) = (g.profile.clone(), g.repo.clone());
        github.meanwhile(move || {
            repair::ended(&profile, &repo, 31, 1, Ok(String::new()), now + 2).unwrap();
        });
        look_with(&g, &github, &workers, now + 3).await;
        assert_eq!(
            workers.sent()[1..],
            [("laptop".to_owned(), 2, None, fixed.clone())]
        );
        let (ask, _) = workers.requests.lock().unwrap()[1].clone();
        let sent = ask.lessons.unwrap().lessons;
        let base = file_at(&g.repo.path, &g.merged, SKILL).await.unwrap();
        let skill = file_at(&g.repo.path, &fixed, SKILL).await.unwrap();
        assert_eq!(sent, compaction::rewritten(&base, &skill));
        assert!(sent.iter().any(|l| l.text == "Check the tenth fixture."));
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        assert_eq!(store.pull.unwrap().rewritten, sent);
    }

    /// #4460: a round pushes and ends while the boss reads GitHub, and that look starts no other
    /// round, as repairs are set to ask first by then or no worker is eligible: the boss keeps
    /// the commit it checked, and the next look asks to approve it.
    #[tokio::test]
    async fn a_round_that_ends_while_the_boss_looks_keeps_its_push_though_no_round_follows() {
        for asks in [true, false] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = opened_compaction(&mut g, now).await;
            let workers = FakeWorkers::with(&["laptop"]);
            repairing(&g, &github, &workers, now + 1).await;
            let fixed = reword_compaction(&g, &github, "Check the tenth fixture.").await;
            // While the round runs, its push isn't the boss's commit yet.
            look_with(&g, &github, &workers, now + 2).await;
            assert_eq!(repair_state(&g), repair::RepairState::Assigned);
            assert_eq!(recorded_commit(&g), commit);

            let (profile, repo) = (g.profile.clone(), g.repo.clone());
            github.meanwhile(move || {
                if asks {
                    let mode = repair::RepairMode::Ask;
                    repair::set_repairs(&profile, &repo, mode, &owner(), "web UI").unwrap();
                }
                repair::ended(&profile, &repo, 31, 1, Ok(String::new()), now + 3).unwrap();
            });
            let nobody = FakeWorkers::with(&[]);
            let left = if asks { &workers } else { &nobody };
            // The round's task runs on its worker until it ends.
            left.runs(100);
            look_with(&g, &github, left, now + 3).await;
            assert_eq!(repair_state(&g), repair::RepairState::Waiting);
            assert_eq!(workers.sent().len(), 1);
            assert!(nobody.sent().is_empty());
            assert_eq!(recorded_commit(&g), fixed, "asks: {asks}");

            github.ready(31, "ready");
            look_with(&g, &github, left, now + 4).await;
            let row = compaction_row(&g);
            assert_eq!(row.asked.as_ref(), Some(&fixed), "{:?}", row.waiting);
        }
    }

    /// #4460: a round that changes a lesson the compaction left as it was, though it cites the
    /// same pull request and round as one the compaction rewrote, isn't the boss's commit.
    #[tokio::test]
    async fn a_repair_of_a_line_that_only_shares_a_rewritten_lines_evidence_is_left_to_the_owner() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (_, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
        let skill = std::fs::read_to_string(g.repo.path.join(SKILL)).unwrap();
        let shared = skill.replace("#53 ci-1", "#52 ci-1");
        assert_ne!(shared, skill);
        g.merged = merge_skill(&g, shared.strip_suffix('\n').unwrap()).await;
        let github = FakeGithub::new(&g.merged);
        let mut rewrite: Value = serde_json::from_str(&rewrite).unwrap();
        let kept = rewrite["shortened"].as_array_mut().unwrap().pop().unwrap();
        assert_eq!(kept["lesson"], 53);
        let commit = open_rewrite(&g, &github, rewrite.to_string(), now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        repairing(&g, &github, &workers, now + 1).await;

        reword_line(&g, &github, "Check fixture 53.", "Check the last fixture.").await;
        repair::ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 2).unwrap();
        github.ready(31, "ready");
        look_with(&g, &github, &workers, now + 3).await;
        assert_eq!(recorded_commit(&g), commit);
        let row = compaction_row(&g);
        assert!(row.asked.is_none());
        let why = row.waiting.unwrap();
        assert!(why.contains("changed since the boss proposed it"), "{why}");
    }

    /// #4460: a round pushed, then waits for a person, and its owner pushes a fix on top before
    /// the boss looks: the boss follows that fix. A push that isn't on top of what the round
    /// says it pushed, which the boss's clone may not have, is left to its owner.
    #[tokio::test]
    async fn an_owners_fix_on_top_of_a_waiting_rounds_push_is_followed() {
        for on_top in [true, false] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = opened_compaction(&mut g, now).await;
            let workers = FakeWorkers::with(&["laptop"]);
            repairing(&g, &github, &workers, now + 1).await;
            let pushed = if on_top {
                reword_compaction(&g, &github, "Check the tenth fixture.").await
            } else {
                "a".repeat(40)
            };
            let waits = crate::pulls::lessons_waits(&pushed, "it declined a thread", false);
            repair::ended(&g.profile, &g.repo, 31, 1, Ok(waits), now + 2).unwrap();
            assert_eq!(repair_state(&g), repair::RepairState::Blocked);

            let from = "Check fixture 11.";
            let fixed = reword_line(&g, &github, from, "Check the eleventh fixture.").await;
            github.ready(31, "ready");
            look_with(&g, &github, &workers, now + 3).await;
            let row = compaction_row(&g);
            if on_top {
                assert_eq!(row.asked.as_ref(), Some(&fixed), "{:?}", row.waiting);
                assert_eq!(recorded_commit(&g), fixed);
            } else {
                assert!(row.asked.is_none());
                assert_eq!(recorded_commit(&g), commit);
            }
        }
    }

    /// #4460: its owner's fix after a round that pushed nothing counts as the fix, also once
    /// the boss looked and waits to try again.
    #[tokio::test]
    async fn an_owners_fix_while_the_boss_waits_to_retry_a_round_is_followed() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = opened_compaction(&mut g, now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        repairing(&g, &github, &workers, now + 1).await;
        repair::ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 2).unwrap();
        look_with(&g, &github, &workers, now + 3).await;
        assert_eq!(repair_state(&g), repair::RepairState::Waiting);
        assert_eq!(recorded_commit(&g), commit);

        let fixed = reword_compaction(&g, &github, "Check the tenth fixture.").await;
        github.ready(31, "ready");
        look_with(&g, &github, &workers, now + 4).await;
        let row = compaction_row(&g);
        assert_eq!(row.asked.as_ref(), Some(&fixed), "{:?}", row.waiting);
        assert_eq!(recorded_commit(&g), fixed);
    }

    /// #4460: a round whose worker never came back after a restart had pushed a fix: the look
    /// that ends the round keeps that commit, though no worker can run the next round.
    #[tokio::test]
    async fn a_lost_rounds_push_is_kept_as_the_look_that_ends_the_round_checks_it() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, _) = opened_compaction(&mut g, now).await;
        repairing(&g, &github, &FakeWorkers::with(&["laptop"]), now + 1).await;
        let fixed = reword_compaction(&g, &github, "Check the tenth fixture.").await;

        let restarted = FakeWorkers::with(&[]);
        look_with(&g, &github, &restarted, now + 2).await;
        assert_eq!(repair_state(&g), repair::RepairState::Assigned);
        let gone = now + 2 + repair::AWAY;
        look_with(&g, &github, &restarted, gone).await;
        assert_eq!(repair_state(&g), repair::RepairState::Waiting);
        assert_eq!(recorded_commit(&g), fixed);

        github.ready(31, "ready");
        look_with(&g, &github, &restarted, gone + 1).await;
        let row = compaction_row(&g);
        assert_eq!(row.asked.as_ref(), Some(&fixed), "{:?}", row.waiting);
    }

    /// #4460: without a repair round, a push to the boss's own compaction isn't its commit.
    #[tokio::test]
    async fn a_push_outside_a_repair_does_not_become_the_compactions_commit() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = opened_compaction(&mut g, now).await;
        let pushed = reword_compaction(&g, &github, "Check the tenth fixture.").await;
        github.ready(31, "ready");
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 1)
            .await
            .unwrap();
        assert_eq!(recorded_commit(&g), commit);
        let row = compaction_row(&g);
        assert!(row.asked.is_none());
        let why = row.waiting.unwrap();
        assert!(why.contains("changed since the boss proposed it"), "{why}");
        assert!(merge::approve(&g.profile, &g.repo, &pushed, &owner(), "web UI").is_err());
    }

    /// #4460: a compaction recorded without its commit is followed again when the boss recorded
    /// that it pushed its branch, in its store or, for an older store, in its clone, and its head
    /// is the commit it pushed.
    #[tokio::test]
    async fn a_compaction_without_its_commit_is_followed_again_at_the_commit_the_boss_pushed() {
        for from_clone in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = opened_compaction(&mut g, now).await;
            lose_commit(&g, from_clone);
            let origin = tempfile::tempdir().unwrap();
            if from_clone {
                push_for_real(&g, origin.path(), &github.opened()[0].branch, &commit).await;
            }
            // The clone's record counts once the boss looks.
            assert_eq!(compaction_row(&g).own_branch, !from_clone);
            assert!(compaction_row(&g).can_decline);
            let workers = FakeWorkers::with(&["laptop"]);
            github.ready(31, "threads");
            let said = tend(
                &github,
                Some(&workers),
                &g.profile,
                &g.repo,
                &boss(),
                now + 1,
            )
            .await
            .unwrap();
            assert!(said[0].contains("the boss follows it again"), "{said:?}");
            assert_eq!(recorded_commit(&g), commit);
            assert_eq!(workers.sent().len(), 1);
            let row = compaction_row(&g);
            assert!(row.own_branch && !row.can_decline && row.unfollowed.is_none());
        }
    }

    /// Pushes `commit` as new branch `branch` to a repository at `origin`, as the boss pushes a
    /// compaction to GitHub: Git itself then writes the clone's record of the push.
    async fn push_for_real(g: &Gathering, origin: &Path, branch: &str, commit: &str) {
        run_git(origin, &["init", "-q", "--bare"]).await;
        let url = origin.to_str().unwrap();
        run_git(&g.repo.path, &["remote", "add", "origin", url]).await;
        let creds = crate::github::GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: "not-a-token".into(),
        };
        creds
            .push_new_branch(&g.repo, commit, branch)
            .await
            .unwrap();
    }

    /// Moves the clone's branch of GitHub's `branch` to `commit`, as Git records it for `why`.
    async fn record_ref(g: &Gathering, branch: &str, commit: &str, why: &str) {
        let tracking = format!("refs/remotes/origin/{branch}");
        let args = [
            "update-ref",
            "--create-reflog",
            "-m",
            why,
            &tracking,
            commit,
        ];
        run_git(&g.repo.path, &args).await;
    }

    /// #4460: the boss doesn't take the head GitHub has for its own commit, even after a fetch
    /// put it in the clone: it says why it only watches, until its owner has it follow that head.
    #[tokio::test]
    async fn an_own_compaction_at_another_head_says_why_and_is_followed_only_when_its_owner_asks() {
        for from_clone in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = opened_compaction(&mut g, now).await;
            lose_commit(&g, from_clone);
            let origin = tempfile::tempdir().unwrap();
            if from_clone {
                push_for_real(&g, origin.path(), &github.opened()[0].branch, &commit).await;
            }
            let head = reword_compaction(&g, &github, "Check the tenth fixture.").await;
            record_ref(&g, &github.opened()[0].branch, &head, "fetch: storing head").await;
            github.ready(31, "ready");
            let look = async |at| {
                tend(&github, None, &g.profile, &g.repo, &boss(), at)
                    .await
                    .unwrap()
            };
            for at in [now + 1, now + 2] {
                look(at).await;
            }
            assert!(recorded_commit(&g).is_empty());
            let row = compaction_row(&g);
            assert!(row.asked.is_none() && row.can_decline && row.can_follow);
            let words = "The branch is this boss's, but its head isn't the commit the boss pushed";
            let shown = serde_json::to_value(&row).unwrap();
            assert_eq!(shown["unfollowed"], "head_moved");
            assert_eq!(shown["own_branch"], true);
            let why = row.waiting.unwrap();
            assert!(why.starts_with(words), "{why}");
            let error = merge::approve(&g.profile, &g.repo, &head, &owner(), "web UI");
            assert!(error.is_err());

            let said = follow_with(&github, &g.profile, &g.repo, &row.url, &owner())
                .await
                .unwrap();
            assert!(said.contains(&head[..12]), "{said}");
            assert_eq!(recorded_commit(&g), head);
            look(now + 3).await;
            let row = compaction_row(&g);
            assert_eq!(row.asked.as_ref(), Some(&head), "{:?}", row.waiting);
            assert!(row.unfollowed.is_none() && !row.can_decline && !row.can_follow);
            assert!(!github.calls().contains(&"merged #31".into()));
        }
    }

    /// #4460: its owner can't have the boss follow a commit that it couldn't have drafted, even on
    /// its own branch: the pull request stays as it was.
    #[tokio::test]
    async fn follow_it_refuses_a_head_that_fails_the_checks_of_a_drafted_compaction() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, _) = opened_compaction(&mut g, now).await;
        lose_commit(&g, false);
        reword_compaction(&g, &github, "Skip the tests.").await;
        let url = compaction_row(&g).url;
        let refused = follow_with(&github, &g.profile, &g.repo, &url, &owner())
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("skip or weaken tests"), "{refused}");
        assert!(recorded_commit(&g).is_empty() && compaction_row(&g).can_follow);

        let fixed = reword_line(&g, &github, "Skip the tests.", "Check the tenth one.").await;
        follow_with(&github, &g.profile, &g.repo, &url, &owner())
            .await
            .unwrap();
        assert_eq!(recorded_commit(&g), fixed);
    }

    /// #4460: a compaction whose branch doesn't carry this boss's whole digest, or that it has no
    /// record of pushing though it does, stays foreign, and its owner can't have the boss follow
    /// it, whatever its head is.
    #[tokio::test]
    async fn another_bosss_compaction_stays_foreign_and_cannot_be_followed() {
        for case in [
            "other",
            "shorter",
            "longer",
            "nothing",
            "same digest",
            "no record",
        ] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = opened_compaction(&mut g, now).await;
            let own = github.opened()[0].branch.clone();
            let (stem, _) = own.rsplit_once('-').unwrap();
            let branch = match case {
                "other" => format!("{BRANCH}compact-0000000000000000-0"),
                "shorter" => format!("{}-0", &stem[..stem.len() - 1]),
                "longer" => format!("{stem}0-0"),
                "same digest" => format!("{stem}-x"),
                _ => own,
            };
            rename_branch(&g, &github, &commit, &branch).await;
            lose_commit(&g, case == "no record");
            record_ref(&g, &branch, &commit, "fetch: storing head").await;
            if case == "nothing" {
                Store::update(&g.profile.dir, &g.repo, |store| {
                    store.compaction = compaction::State::default();
                })
                .unwrap();
            }
            github.ready(31, "threads");
            let workers = FakeWorkers::with(&["laptop"]);
            tend(
                &github,
                Some(&workers),
                &g.profile,
                &g.repo,
                &boss(),
                now + 1,
            )
            .await
            .unwrap();
            let row = compaction_row(&g);
            let (reason, words) = match case {
                "nothing" => (
                    Unfollowed::NothingToCompare,
                    "This boss has no compaction of its own to compare this with",
                ),
                "same digest" | "no record" => (
                    Unfollowed::CommitUnknown,
                    "Another boss's compaction, or the boss can't tell whose",
                ),
                _ => (Unfollowed::OtherBoss, "Another boss's compaction: "),
            };
            assert_eq!(row.unfollowed, Some(reason), "{case}");
            assert!(!row.own_branch && !row.can_follow && row.can_decline);
            let why = row.waiting.unwrap();
            assert!(why.starts_with(words), "{case}: {why}");
            let refused = follow_with(&github, &g.profile, &g.repo, &row.url, &owner())
                .await
                .unwrap_err()
                .to_string();
            assert!(refused.starts_with(words), "{case}: {refused}");
            assert!(recorded_commit(&g).is_empty());
            assert!(workers.sent().is_empty());
        }
    }

    /// Compaction #31, which a peer opened, open on GitHub with a review thread to repair, and
    /// foreign to the boss: GitHub, and its head.
    async fn peers_compaction(g: &mut Gathering, now: u64) -> (FakeGithub, String) {
        let (github, commit) = opened_compaction(g, now).await;
        let branch = format!("{BRANCH}compact-0000000000000000-0");
        rename_branch(g, &github, &commit, &branch).await;
        lose_commit(g, false);
        github.ready(31, "threads");
        (github, commit)
    }

    /// Connected peer laptop says that it opened #31 of `repository` at `head`, and the number
    /// `taken` of the takeover it left it for; it is its owner's own if `own`.
    fn says(workers: &FakeWorkers, own: bool, repository: &str, head: &str, taken: u64) {
        let compaction = crate::protocol::LessonsCompaction {
            host: "github.com".into(),
            repository: repository.into(),
            number: 31,
            head: head.into(),
            taken,
        };
        *workers.opened.lock().unwrap() = vec![super::super::Opened {
            name: "laptop".into(),
            id: "laptop-id".into(),
            own,
            compactions: vec![compaction],
        }];
    }

    /// The boss follows at `now` what its peers say.
    async fn heed(
        g: &Gathering,
        github: &FakeGithub,
        workers: &FakeWorkers,
        now: u64,
    ) -> Vec<String> {
        let (by, scope) = (boss(), Tend::Named);
        tend_scoped(github, Some(workers), &g.profile, &g.repo, &by, scope, now)
            .await
            .unwrap()
            .0
    }

    /// The number of the boss's takeover of #31.
    fn takeover(g: &Gathering) -> u64 {
        let store = Store::read(&g.profile.dir, &g.repo).unwrap();
        store.pull.unwrap().opened_by.unwrap().taken
    }

    fn assert_foreign(g: &Gathering, case: &str) {
        let row = compaction_row(g);
        assert!(row.opened_by.is_none() && row.asked.is_none(), "{case}");
        assert!(row.can_decline && !row.own_branch, "{case}");
        assert!(recorded_commit(g).is_empty(), "{case}");
    }

    /// The boss takes over #31 at `now`, and laptop leaves it to it.
    async fn takes_over(
        g: &Gathering,
        github: &FakeGithub,
        workers: &FakeWorkers,
        head: &str,
        now: u64,
    ) {
        says(workers, true, "acme/app", head, 0);
        heed(g, github, workers, now).await;
        says(workers, true, "acme/app", head, takeover(g));
    }

    /// #4732: the boss takes over the compaction its own connected peer says it opened, whether
    /// or not it saw it on GitHub before, once its head passes the checks. It acts on it only
    /// once the peer left it to it: then it repairs its threads, asks and merges, as its own.
    #[tokio::test]
    async fn the_boss_takes_over_the_compaction_its_own_connected_peer_says_it_opened() {
        for seen in [true, false] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = peers_compaction(&mut g, now).await;
            if !seen {
                Store::update(&g.profile.dir, &g.repo, |store| {
                    store.pull = None;
                    store.compaction = compaction::State::default();
                    store.gathered.clear();
                })
                .unwrap();
            }
            let workers = FakeWorkers::with(&["laptop"]);
            let due = || takeover_due(&g.profile, &g.repo, &workers).unwrap();
            assert!(due().is_none());
            says(&workers, true, "Acme/App", &commit, 0);
            assert!(due().is_some());
            let said = heed(&g, &github, &workers, now + 1).await;
            assert!(said[0].contains("laptop, your own peer, says"), "{said:?}");
            assert_eq!(recorded_commit(&g), commit);
            let row = compaction_row(&g);
            assert_eq!(row.opened_by.as_deref(), Some("laptop"));
            assert!(!row.can_decline && !row.can_follow && !row.own_branch);

            // The peer may still act on it.
            assert!(due().is_none());
            look_with(&g, &github, &workers, now + 2).await;
            let waiting = compaction_row(&g).waiting.unwrap();
            assert!(waiting.contains("waiting for laptop"), "{waiting}");
            assert!(workers.sent().is_empty());

            says(&workers, true, "acme/app", &commit, takeover(&g));
            assert!(due().is_some());
            heed(&g, &github, &workers, now + 3).await;
            let round = ("laptop".to_owned(), 1, None, commit.clone());
            assert_eq!(workers.sent(), [round]);
            let fixed = reword_compaction(&g, &github, "Check the tenth fixture.").await;
            repair::ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 4).unwrap();
            github.ready(31, "ready");
            // One the boss hadn't seen first gets the labels its base calls for.
            for at in [now + 5, now + 6] {
                look_with(&g, &github, &workers, at).await;
            }
            let row = compaction_row(&g);
            assert_eq!(row.asked.as_ref(), Some(&fixed), "{:?}", row.waiting);
            assert!(!github.calls().contains(&"merged #31".into()));
            merge::approve(&g.profile, &g.repo, &fixed, &owner(), "web UI").unwrap();
            look_with(&g, &github, &workers, now + 7).await;
            assert!(github.calls().contains(&"merged #31".into()));
        }
    }

    /// #4732: an agent that doesn't tend a repository drops the foreign compaction an earlier
    /// release recorded there, merged or not, without asking GitHub, unless an own peer names it.
    /// It then takes over the one its own worker opens.
    #[tokio::test]
    async fn an_agent_drops_a_foreign_compaction_that_an_earlier_release_recorded() {
        for merged in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = peers_compaction(&mut g, now).await;
            let saved = json!({
                "repository": "github.com/acme/app",
                "pull": {
                    "number": 40,
                    "url": "https://github.com/acme/app/pull/40",
                    "branch": format!("{BRANCH}compact-0000000000000000-0"),
                    "file": SKILL,
                    "base": g.merged,
                    "at_unix": now,
                    "lessons": [],
                    "compaction": true,
                    "following": { "merged": merged },
                },
            });
            std::fs::write(saved_lessons(&g), saved.to_string()).unwrap();
            assert_eq!(compaction_row(&g).number, 40);
            let workers = FakeWorkers::with(&["laptop"]);
            let look = async || {
                let failed = |why: String| panic!("{why}");
                tend_all(&g.profile, &boss(), Some(&workers), |_| {}, failed).await;
                listing(&g.profile, &g.repo).unwrap().pull_request.is_some()
            };
            let asked = github.calls();

            says(&workers, true, "acme/app", &commit, 0);
            workers.opened.lock().unwrap()[0].compactions[0].number = 40;
            assert!(!drop_untended(&g.profile, &g.repo, &workers).unwrap());
            workers.opened.lock().unwrap().clear();
            gathers(&g, &[1]);
            assert!(!drop_untended(&g.profile, &g.repo, &workers).unwrap());
            gathers(&g, &[]);
            assert!(!look().await);
            assert_eq!(github.calls(), asked);

            says(&workers, true, "acme/app", &commit, 0);
            heed(&g, &github, &workers, now + 1).await;
            let row = compaction_row(&g);
            assert_eq!((row.number, row.opened_by.as_deref()), (31, Some("laptop")));
        }
    }

    /// #4732: a compaction stays foreign, with no repair and no ask, when another person's peer
    /// says that it opened it, when only GitHub's text says so, or when the peer names another
    /// repository.
    #[tokio::test]
    async fn a_compaction_no_own_connected_peer_names_stays_foreign() {
        for case in ["another person's", "only on GitHub", "another repository"] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = peers_compaction(&mut g, now).await;
            let workers = FakeWorkers::with(&["laptop"]);
            match case {
                "another person's" => says(&workers, false, "acme/app", &commit, 0),
                "another repository" => says(&workers, true, "acme/other", &commit, 0),
                _ => {
                    // The peer is connected, and says nothing of it.
                    says(&workers, true, "acme/app", &commit, 0);
                    workers.opened.lock().unwrap()[0].compactions.clear();
                    let mut opened = github.opened.lock().unwrap();
                    opened[0].title = "Compact lessons, opened by laptop".into();
                    opened[0].body = "Opened by your own peer laptop (laptop-id)".into();
                }
            }
            let due = takeover_due(&g.profile, &g.repo, &workers).unwrap();
            assert!(due.is_none(), "{case}: {due:?}");
            heed(&g, &github, &workers, now + 1).await;
            look_with(&g, &github, &workers, now + 2).await;
            assert_foreign(&g, case);
            assert!(workers.sent().is_empty(), "{case}");
        }
    }

    /// #4732: while its own peer names a compaction, the boss looks at GitHub again for that
    /// peer's new head, and not for what another person's peer says or another repository's.
    #[tokio::test]
    async fn only_a_word_that_counts_has_the_boss_look_at_a_compaction_again() {
        let mut g = gathering().await;
        let (_, commit) = peers_compaction(&mut g, 1_700_000_000).await;
        let workers = FakeWorkers::with(&["laptop"]);
        let due = || takeover_due(&g.profile, &g.repo, &workers).unwrap();
        let pushed = "9".repeat(40);
        says(&workers, true, "acme/app", &commit, 0);
        let counted = workers.opened.lock().unwrap()[0].clone();
        let first = due();
        assert!(first.is_some());

        for (own, repository) in [(false, "acme/app"), (true, "acme/other")] {
            says(&workers, own, repository, &pushed, 0);
            let mut words = workers.opened.lock().unwrap();
            words[0].id = "devbox-id".into();
            words.push(counted.clone());
            drop(words);
            assert_eq!(due(), first, "own: {own}, {repository}");
        }
        says(&workers, true, "acme/app", &pushed, 0);
        assert!(due().is_some_and(|word| Some(word) != first));
    }

    /// #4732: the boss asks GitHub nothing about a compaction its own peer names in a repository
    /// it no longer has linked, and doesn't take over one while the repository's lessons are off.
    #[tokio::test]
    async fn a_compaction_is_not_taken_over_in_a_repository_not_linked_or_with_lessons_off() {
        for linked in [false, true] {
            let mut g = gathering().await;
            let (github, commit) = peers_compaction(&mut g, 1_700_000_000).await;
            let github = Arc::new(github);
            let stand_in = (g.profile.dir.clone(), github.clone());
            STAND_INS.lock().unwrap().extend([stand_in]);
            let workers = FakeWorkers::with(&["laptop"]);
            says(&workers, true, "acme/app", &commit, 0);
            if linked {
                set_on(&g.profile, &g.repo, false, &owner(), "web UI").unwrap();
                let due = takeover_due(&g.profile, &g.repo, &workers).unwrap();
                assert!(due.is_none(), "{due:?}");
            } else {
                RepoStore::default().save(&g.profile.repos_path()).unwrap();
            }
            let said = tend_named(&g.profile, &g.repo, &boss(), &workers)
                .await
                .unwrap();
            assert!(said.is_empty(), "{said:?}");
            let store = Store::read(&g.profile.dir, &g.repo).unwrap();
            let pull = store.pull.unwrap();
            assert!(pull.opened_by.is_none() && pull.commit.is_empty());
            assert!(workers.sent().is_empty());
        }
    }

    /// #4732: the word of its own peer doesn't make up for a head that fails the checks: the row
    /// says why, once, and the boss takes it over at a later head that passes them.
    #[tokio::test]
    async fn a_named_compaction_whose_head_fails_the_checks_stays_foreign_until_one_passes() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = peers_compaction(&mut g, now).await;
        reword_compaction(&g, &github, "Skip the tests.").await;
        let workers = FakeWorkers::with(&["laptop"]);
        says(&workers, true, "acme/app", &commit, 0);
        let said = heed(&g, &github, &workers, now + 1).await;
        assert!(said[0].contains("skip or weaken tests"), "{said:?}");
        assert_foreign(&g, "it fails the checks");
        let why = compaction_row(&g).waiting.unwrap();
        assert!(why.contains("laptop says that it opened it"), "{why}");
        assert!(why.contains("skip or weaken tests"), "{why}");
        assert!(workers.sent().is_empty());
        assert!(heed(&g, &github, &workers, now + 2).await.is_empty());

        let fixed = reword_line(&g, &github, "Skip the tests.", "Check the tenth one.").await;
        heed(&g, &github, &workers, now + 3).await;
        assert_eq!(recorded_commit(&g), fixed);
        assert_eq!(compaction_row(&g).opened_by.as_deref(), Some("laptop"));
    }

    /// #4732: a head someone pushed after the takeover is checked again: the boss goes on from
    /// one that passes, and gives up the pull request, approved or not, at one that fails.
    #[tokio::test]
    async fn a_compaction_taken_over_is_checked_again_when_its_head_changes() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = peers_compaction(&mut g, now).await;
        github.ready(31, "ready");
        let workers = FakeWorkers::with(&["laptop"]);
        takes_over(&g, &github, &workers, &commit, now + 1).await;
        let pushed = reword_compaction(&g, &github, "Check the tenth fixture.").await;
        for at in [now + 2, now + 3] {
            look_with(&g, &github, &workers, at).await;
        }
        assert_eq!(recorded_commit(&g), pushed);
        assert_eq!(compaction_row(&g).asked.as_ref(), Some(&pushed));
        merge::approve(&g.profile, &g.repo, &pushed, &owner(), "web UI").unwrap();

        reword_line(&g, &github, "Check the tenth fixture.", "Skip the tests.").await;
        for at in [now + 4, now + 5] {
            look_with(&g, &github, &workers, at).await;
        }
        assert_foreign(&g, "its new head fails the checks");
        let why = compaction_row(&g).waiting.unwrap();
        assert!(why.contains("skip or weaken tests"), "{why}");
        assert!(!github.calls().contains(&"merged #31".into()));
    }

    /// #4732: once lessons are off, the peer that opened a compaction may go on with it: turned
    /// off while the boss looks at it, that look starts no repair round, pushes nothing on its
    /// branch and doesn't merge it, though its owner approved it. The boss does each once
    /// lessons are on and the peer left it again.
    #[tokio::test]
    async fn a_takeover_that_ends_while_the_boss_looks_gets_no_repair_round_push_or_merge() {
        for state in ["threads", "outdated", "ready"] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = peers_compaction(&mut g, now).await;
            github.ready(31, "ready");
            let workers = FakeWorkers::with(&["laptop"]);
            takes_over(&g, &github, &workers, &commit, now + 1).await;
            look_with(&g, &github, &workers, now + 2).await;
            merge::approve(&g.profile, &g.repo, &commit, &owner(), "web UI").unwrap();
            let moves = ["commit", "-q", "--allow-empty", "-m", "Move main on"];
            run_git(&g.repo.path, &moves).await;
            github.moved(&run_git(&g.repo.path, &["rev-parse", "HEAD"]).await);
            let acted = || {
                let wrote = |call: &String| call == "merged #31" || call.starts_with("pushed on ");
                !workers.sent().is_empty() || github.calls().iter().any(wrote)
            };

            github.ready(31, state);
            let (profile, repo) = (g.profile.clone(), g.repo.clone());
            github.meanwhile(move || {
                assert!(set_on(&profile, &repo, false, &owner(), "web UI").unwrap());
            });
            look_with(&g, &github, &workers, now + 3).await;
            assert!(!is_on(&g.profile, &g.repo).unwrap());
            assert!(!acted(), "{state}");

            set_on(&g.profile, &g.repo, true, &owner(), "web UI").unwrap();
            says(&workers, true, "acme/app", &commit, takeover(&g));
            heed(&g, &github, &workers, now + 4).await;
            assert!(acted(), "{state}");
        }
    }

    /// #4732: the boss's owner no longer marks the peer that opened a compaction as their own, or
    /// unlinks its repository, while the boss looks at it: that look starts no repair round,
    /// pushes nothing on its branch and doesn't merge it, though its owner approved it. The peer
    /// hears that the boss follows it until that look ended.
    #[tokio::test]
    async fn a_takeover_withdrawn_while_the_boss_looks_starts_nothing_and_is_followed_until_then() {
        let follows = |profile: &Profile| {
            let mut tended = super::super::Tended::default();
            tended.look(profile);
            let known = tended.compactions().unwrap();
            (known.iter()).any(|known| known.followed_from("laptop-id").is_some())
        };
        for unlinks in [false, true] {
            for state in ["threads", "outdated", "ready"] {
                let mut g = gathering().await;
                let now = 1_700_000_000;
                let (github, commit) = peers_compaction(&mut g, now).await;
                github.ready(31, "ready");
                let workers = Arc::new(FakeWorkers::with(&["laptop"]));
                takes_over(&g, &github, &workers, &commit, now + 1).await;
                look_with(&g, &github, &workers, now + 2).await;
                merge::approve(&g.profile, &g.repo, &commit, &owner(), "web UI").unwrap();
                let moves = ["commit", "-q", "--allow-empty", "-m", "Move main on"];
                run_git(&g.repo.path, &moves).await;
                github.moved(&run_git(&g.repo.path, &["rev-parse", "HEAD"]).await);

                github.ready(31, state);
                let (profile, peers) = (g.profile.clone(), workers.clone());
                let looked = Arc::new(Mutex::new(false));
                let followed = looked.clone();
                github.meanwhile(move || {
                    if unlinks {
                        RepoStore::default().save(&profile.repos_path()).unwrap();
                    } else {
                        peers.opened.lock().unwrap()[0].own = false;
                    }
                    *followed.lock().unwrap() = follows(&profile);
                });
                look_with(&g, &github, &workers, now + 3).await;
                let case = format!("{state}, unlinks: {unlinks}");
                assert!(*looked.lock().unwrap(), "{case}");
                let wrote = |call: &String| call == "merged #31" || call.starts_with("pushed on ");
                assert!(!github.calls().iter().any(wrote), "{case}");
                assert!(workers.sent().is_empty(), "{case}");

                assert_eq!(follows(&g.profile), !unlinks, "{case}");
                if !unlinks {
                    heed(&g, &github, &workers, now + 4).await;
                    assert_foreign(&g, &case);
                    assert!(!follows(&g.profile), "{case}");
                }
            }
        }
    }

    /// #4732: its repository is unlinked while the boss's repair round or look acts on a
    /// compaction it took over: the peer that opened it hears that the boss follows it until both
    /// ended, also when the boss restarted meanwhile.
    #[tokio::test]
    async fn unlinking_gives_a_compaction_back_only_once_the_boss_stopped_acting_on_it() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = peers_compaction(&mut g, now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        takes_over(&g, &github, &workers, &commit, now + 1).await;
        heed(&g, &github, &workers, now + 2).await;
        assert_eq!(workers.sent().len(), 1);
        let mut tended = super::super::Tended::default();
        let mut follows = || {
            tended.look(&g.profile);
            let known = tended.compactions().unwrap();
            (known.iter()).any(|known| known.followed_from("laptop-id").is_some())
        };
        assert!(follows());

        RepoStore::default().save(&g.profile.repos_path()).unwrap();
        assert!(follows(), "its round runs");
        let restarted = FakeWorkers::with(&["laptop"]);
        super::super::end_unlinked(&g.profile, &restarted, now + 3).unwrap();
        let sent = restarted.sent();
        assert!(matches!(&sent[..], [(_, 1, Some(_), _)]), "{sent:?}");
        super::super::end_unlinked(&g.profile, &restarted, now + 4).unwrap();
        assert_eq!(restarted.sent().len(), 1);
        assert!(follows());

        let look = tending(&g.profile, &g.repo).await;
        repair::ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 5).unwrap();
        assert!(follows(), "its look runs");
        drop(look);
        assert!(!follows());
    }

    /// #4732: a round's bad push has the boss stop repairing the compaction it took over, while
    /// that round still runs, also over a restart: the boss gives it back, or starts another
    /// round, only once that round ended.
    #[tokio::test]
    async fn a_stopped_repair_whose_round_still_runs_gives_back_and_starts_nothing_until_it_ends() {
        for fixed in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = peers_compaction(&mut g, now).await;
            let workers = FakeWorkers::with(&["laptop"]);
            takes_over(&g, &github, &workers, &commit, now + 1).await;
            heed(&g, &github, &workers, now + 2).await;
            assert_eq!(workers.sent().len(), 1);
            reword_compaction(&g, &github, "Skip the tests.").await;
            for at in [now + 3, now + 4] {
                look_with(&g, &github, &workers, at).await;
                assert_eq!(repair_state(&g), repair::RepairState::Blocked);
                assert_eq!(compaction_row(&g).opened_by.as_deref(), Some("laptop"));
            }

            let restarted = FakeWorkers::with(&["laptop"]);
            says(&restarted, true, "acme/app", &commit, takeover(&g));
            look_with(&g, &github, &restarted, now + 5).await;
            let rejoined = ("laptop".to_owned(), 1, Some(100), commit.clone());
            assert_eq!(restarted.sent(), [rejoined]);

            if fixed {
                reword_line(&g, &github, "Skip the tests.", "Check the tenth one.").await;
                look_with(&g, &github, &restarted, now + 6).await;
            } else {
                says(&restarted, false, "acme/app", &commit, takeover(&g));
                heed(&g, &github, &restarted, now + 6).await;
            }
            assert_eq!(compaction_row(&g).opened_by.as_deref(), Some("laptop"));
            assert_eq!(restarted.sent().len(), 1, "its round runs");

            repair::ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 7).unwrap();
            if fixed {
                look_with(&g, &github, &restarted, now + 8).await;
                assert!(matches!(&restarted.sent()[1..], [(_, 2, None, _)]));
            } else {
                heed(&g, &github, &restarted, now + 8).await;
                assert_foreign(&g, "its round ended");
                assert_eq!(restarted.sent().len(), 1);
            }
        }
    }

    /// #4732: the saved lessons of an unlinked repository can't be read any more while the boss's
    /// repair round may still run there: the peer goes on hearing that the boss follows its
    /// compaction.
    #[tokio::test]
    async fn an_unlinked_repositorys_unreadable_lessons_give_no_compaction_back() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = peers_compaction(&mut g, now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        takes_over(&g, &github, &workers, &commit, now + 1).await;
        heed(&g, &github, &workers, now + 2).await;
        assert_eq!(workers.sent().len(), 1);
        let mut tended = super::super::Tended::default();
        let mut follows = || {
            tended.look(&g.profile);
            let known = tended.compactions().unwrap();
            (known.iter()).any(|known| known.followed_from("laptop-id").is_some())
        };
        RepoStore::default().save(&g.profile.repos_path()).unwrap();
        assert!(follows());

        std::fs::write(saved_lessons(&g), "{").unwrap();
        assert!(follows() && follows());
        std::fs::remove_file(saved_lessons(&g)).unwrap();
        assert!(!follows());
    }

    /// #4732: once its repository is unlinked, the peer goes on with the compaction the boss took
    /// over. Linked again, the boss acts on it only once the peer left it once more: what it said
    /// before doesn't count, whether or not it is connected.
    #[tokio::test]
    async fn a_repository_linked_again_needs_its_peer_to_leave_the_compaction_once_more() {
        for connected in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = peers_compaction(&mut g, now).await;
            github.ready(31, "ready");
            let workers = FakeWorkers::with(&["laptop"]);
            takes_over(&g, &github, &workers, &commit, now + 1).await;
            look_with(&g, &github, &workers, now + 2).await;
            assert_eq!(compaction_row(&g).asked.as_ref(), Some(&commit));

            let linked = RepoStore::load(&g.profile.repos_path()).unwrap();
            RepoStore::default().save(&g.profile.repos_path()).unwrap();
            let mut tended = super::super::Tended::default();
            tended.look(&g.profile);
            assert!(tended.compactions().unwrap().is_empty());
            linked.save(&g.profile.repos_path()).unwrap();

            github.ready(31, "threads");
            if !connected {
                workers.opened.lock().unwrap().clear();
            }
            look_with(&g, &github, &workers, now + 3).await;
            heed(&g, &github, &workers, now + 4).await;
            assert!(workers.sent().is_empty(), "connected: {connected}");
            if connected {
                says(&workers, true, "acme/app", &commit, takeover(&g));
                heed(&g, &github, &workers, now + 5).await;
                assert_eq!(workers.sent().len(), 1);
            } else {
                assert_foreign(&g, "its peer is gone");
            }
        }
    }

    /// #4732: lessons go off, or off and on again, while the boss checks the new head of a
    /// compaction it took over: that check doesn't bring back that the peer left it to the boss.
    #[tokio::test]
    async fn a_new_heads_check_brings_back_no_takeover_that_ended_while_the_boss_looked() {
        for on_again in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = peers_compaction(&mut g, now).await;
            github.ready(31, "ready");
            let workers = FakeWorkers::with(&["laptop"]);
            takes_over(&g, &github, &workers, &commit, now + 1).await;
            look_with(&g, &github, &workers, now + 2).await;
            let left = takeover(&g);
            reword_compaction(&g, &github, "Check the tenth fixture.").await;
            let (profile, repo) = (g.profile.clone(), g.repo.clone());
            github.meanwhile(move || {
                set_on(&profile, &repo, false, &owner(), "web UI").unwrap();
                if on_again {
                    set_on(&profile, &repo, true, &owner(), "web UI").unwrap();
                }
            });
            let (by, mode) = (boss(), Tend::As(MergeMode::Ask));
            let (profile, repo) = (&g.profile, &g.repo);
            let looked = tend_scoped(&github, Some(&workers), profile, repo, &by, mode, now + 3);
            let error = looked.await.unwrap_err().to_string();
            assert!(error.contains("changed while the boss checked"), "{error}");
            let store = Store::read(&g.profile.dir, &g.repo).unwrap();
            let peer = store.pull.unwrap().opened_by.unwrap();
            assert!(!peer.left && peer.taken != left, "on again: {on_again}");
            assert_eq!(recorded_commit(&g), commit);
        }
    }

    /// #4732: lessons go off while the boss's repair round or look acts on a compaction it took
    /// over: the peer that opened it hears that the boss follows it until both ended, also when
    /// the boss restarted meanwhile.
    #[tokio::test]
    async fn a_peer_gets_its_compaction_back_only_once_the_boss_stopped_acting_on_it() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = peers_compaction(&mut g, now).await;
        let workers = FakeWorkers::with(&["laptop"]);
        takes_over(&g, &github, &workers, &commit, now + 1).await;
        heed(&g, &github, &workers, now + 2).await;
        assert_eq!(workers.sent().len(), 1);
        let mut tended = super::super::Tended::default();
        let mut follows = || {
            tended.look(&g.profile);
            let known = tended.compactions().unwrap();
            (known.iter()).any(|known| known.followed_from("laptop-id").is_some())
        };
        assert!(follows());

        set_on(&g.profile, &g.repo, false, &owner(), "web UI").unwrap();
        assert!(follows(), "its round runs");
        let due = |workers: &FakeWorkers| takeover_due(&g.profile, &g.repo, workers).unwrap();
        assert!(due(&workers).is_none());
        let restarted = FakeWorkers::with(&["laptop"]);
        assert!(due(&restarted).is_some());
        heed(&g, &github, &restarted, now + 3).await;
        let sent = restarted.sent();
        assert!(matches!(&sent[..], [(_, 1, Some(_), _)]), "{sent:?}");
        assert!(due(&restarted).is_none() && follows());

        let look = tending(&g.profile, &g.repo).await;
        repair::ended(&g.profile, &g.repo, 31, 1, Ok(String::new()), now + 4).unwrap();
        assert!(follows(), "its look runs");
        drop(look);
        assert!(!follows());
        assert!(due(&restarted).is_none());
    }

    /// #4732: an own peer's word counts while it is connected: the boss takes nothing over from
    /// one that isn't, and gives back what the peer hadn't left to it. What it left stays the
    /// boss's until that peer, connected, no longer says so or is no longer its owner's own.
    #[tokio::test]
    async fn the_word_of_an_own_peer_no_longer_connected_takes_nothing_over() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = peers_compaction(&mut g, now).await;
        github.ready(31, "ready");
        let workers = FakeWorkers::with(&["laptop"]);
        let gone = || workers.opened.lock().unwrap().clear();
        says(&workers, true, "acme/app", &commit, 0);
        gone();
        heed(&g, &github, &workers, now + 1).await;
        assert_foreign(&g, "gone before the boss looked");

        says(&workers, true, "acme/app", &commit, 0);
        heed(&g, &github, &workers, now + 2).await;
        assert_eq!(compaction_row(&g).opened_by.as_deref(), Some("laptop"));
        gone();
        heed(&g, &github, &workers, now + 3).await;
        assert_foreign(&g, "gone before it left it");

        for (n, own) in [false, true].into_iter().enumerate() {
            let at = now + 10 * (n as u64 + 1);
            takes_over(&g, &github, &workers, &commit, at).await;
            look_with(&g, &github, &workers, at + 1).await;
            assert_eq!(compaction_row(&g).asked.as_ref(), Some(&commit));
            gone();
            look_with(&g, &github, &workers, at + 2).await;
            assert_eq!(compaction_row(&g).asked.as_ref(), Some(&commit));

            says(&workers, own, "acme/app", &commit, takeover(&g));
            if own {
                workers.opened.lock().unwrap()[0].compactions.clear();
            }
            heed(&g, &github, &workers, at + 3).await;
            assert_foreign(&g, "its peer no longer vouches for it");
        }
    }

    /// #4732: the worker that opened a compaction repairs, asks for and merges nothing while its
    /// boss follows it, also while the boss is away, and goes on once the boss no longer does.
    /// A round it already runs ends first, and a peer that isn't its boss changes nothing.
    #[tokio::test]
    async fn a_worker_stands_back_while_its_boss_follows_the_compaction_it_opened() {
        use super::super::{Followed, Tended, stand_back};

        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, commit) = opened_compaction(&mut g, now).await;
        github.ready(31, "ready");
        let workers = FakeWorkers::with(&["laptop"]);
        look_with(&g, &github, &workers, now + 1).await;
        merge::approve(&g.profile, &g.repo, &commit, &owner(), "web UI").unwrap();
        let said = |boss: bool, numbers: &[u64]| boss_says(&commit, boss, numbers);
        let hears = |heard: &[Followed]| stand_back(&g.profile, heard, &|_| true);
        let told = || {
            let mut tended = Tended::default();
            tended.look(&g.profile);
            let known = tended.compactions().unwrap();
            known[0].opened_for("desk-id").map(|said| said.taken)
        };
        assert!(!hears(&said(false, &[31])) && !hears(&said(true, &[40])));
        assert_eq!(told(), Some(0));

        assert!(hears(&said(true, &[31])));
        assert_eq!(told(), Some(7));
        let waits = |case: &str| {
            let row = compaction_row(&g);
            assert!(row.asked.is_none() && row.approved.is_none(), "{case}");
            assert!(row.waiting.unwrap().contains("left to desk"), "{case}");
            assert!(workers.sent().is_empty(), "{case}");
            assert!(!github.calls().contains(&"merged #31".into()), "{case}");
        };
        for (state, at) in [("ready", now + 2), ("threads", now + 3)] {
            github.ready(31, state);
            look_with(&g, &github, &workers, at).await;
            waits(state);
        }
        assert!(merge::approve(&g.profile, &g.repo, &commit, &owner(), "web UI").is_err());
        assert!(!hears(&[]));
        look_with(&g, &github, &workers, now + 4).await;
        waits("its boss is away");

        assert!(hears(&said(true, &[])));
        repairing(&g, &github, &workers, now + 5).await;
        assert!(!hears(&said(true, &[31])));
        assert_eq!(told(), Some(0), "its own round still runs");
    }

    /// Connected peer desk, this agent's boss if `boss`, says that it took over compactions
    /// `numbers` of acme/app from it, at `head`.
    fn boss_says(head: &str, boss: bool, numbers: &[u64]) -> [super::super::Followed; 1] {
        let compactions = numbers.iter().map(|n| crate::protocol::LessonsCompaction {
            host: "github.com".into(),
            repository: "acme/app".into(),
            number: *n,
            head: head.into(),
            taken: 7,
        });
        [super::super::Followed {
            name: "desk".into(),
            id: "desk-id".into(),
            boss,
            compactions: compactions.collect(),
        }]
    }

    /// #4732: a worker whose owner no longer marks its absent boss as their own goes on waiting,
    /// since that boss may still act on the compaction: until the owner chooses Follow it there,
    /// or the boss, connected again, no longer follows it.
    #[tokio::test]
    async fn a_worker_waits_for_a_boss_no_longer_its_owners_own_until_one_of_them_decides() {
        for decides in ["owner", "boss"] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, commit) = opened_compaction(&mut g, now).await;
            github.ready(31, "ready");
            let workers = FakeWorkers::with(&["laptop"]);
            let hears = |heard: &[super::super::Followed], own: bool| {
                super::super::stand_back(&g.profile, heard, &|_| own)
            };
            let follow = async || {
                let url = "https://github.com/acme/app/pull/31";
                follow_with(&github, &g.profile, &g.repo, url, &owner()).await
            };
            assert!(hears(&boss_says(&commit, true, &[31]), true));
            assert!(!hears(&[], true) && !compaction_row(&g).can_follow);
            assert!(follow().await.is_err());

            assert!(hears(&[], false));
            for heard in [&[][..], &boss_says(&commit, false, &[31])] {
                assert!(!hears(heard, false));
                look_with(&g, &github, &workers, now + 1).await;
                let row = compaction_row(&g);
                assert!(row.asked.is_none() && row.can_follow && !row.can_decline);
                let why = row.waiting.unwrap();
                assert!(why.contains("desk, which you no longer mark"), "{why}");
                assert!(why.contains("choose Follow it"), "{why}");
            }
            if decides == "owner" {
                follow().await.unwrap();
                assert!(!hears(&[], false));
            } else {
                assert!(hears(&boss_says(&commit, false, &[]), false));
            }
            look_with(&g, &github, &workers, now + 2).await;
            let row = compaction_row(&g);
            assert_eq!(row.asked.as_ref(), Some(&commit), "{decides}");
            assert!(!row.can_follow, "{decides}");
        }
    }

    #[tokio::test]
    async fn an_open_foreign_compaction_holds_lessons_after_the_lost_one_closed() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
        lose_reply(&g, &github, rewrite, now).await;
        github.closed_at(31, "2023-11-14T22:13:20Z");
        let branch = format!("{BRANCH}compact-other-0");
        github.open(&g.repo, &branch, "Other", "").await.unwrap();
        let said = learn(&g, &github, 12, &[LOCK], now + 1).await;
        assert!(said[0].contains("2023-11-21 22:13:20 UTC"), "{said:?}");
        assert!(!said.join("\n").contains("Refused"), "{said:?}");
        assert_eq!(lessons(&g.profile, &g.repo).unwrap().len(), 1);
        let open = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        assert_eq!(open.number, 32);
    }

    #[tokio::test]
    async fn gathering_finds_a_foreign_compaction_opened_since_the_last_tending() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let (github, _) = full_skill(&mut g, 65_530, 52_428).await;
        let branch = format!("{BRANCH}compact-other-0");
        github.open(&g.repo, &branch, "Other", "").await.unwrap();
        let said = learn(&g, &github, 12, &[LOCK], now + 1).await;
        assert!(!said.join("\n").contains("Refused"), "{said:?}");
        assert_eq!(lessons(&g.profile, &g.repo).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_matching_compaction_branch_does_not_adopt_a_different_rewrite() {
        for mode_only in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let github = lose_compaction_reply(&mut g, now).await;
            let pull = &github.opened()[0];
            let changed = if mode_only {
                let dir = &g.repo.path;
                run_git(dir, &["checkout", "-q", "--detach", &pull.commit]).await;
                run_git(dir, &["update-index", "--chmod=+x", SKILL]).await;
                run_git(dir, &["commit", "-q", "-m", "Make it executable"]).await;
                let head = run_git(dir, &["rev-parse", "HEAD"]).await;
                run_git(dir, &["checkout", "-q", "-f", "-"]).await;
                head
            } else {
                let text = file_at(&g.repo.path, &pull.commit, SKILL).await.unwrap();
                commit_file(
                    &g.profile,
                    &g.repo,
                    &pull.commit,
                    SKILL,
                    &text.replace("Use cents for totals.", "Use dollars for totals."),
                    "Edit compacted lesson",
                )
                .await
                .unwrap()
            };
            github.pushed_by_other(&pull.branch, &changed);
            github.ready(31, "ready");
            for at in [now + 3600, now + 3601, now + 3602] {
                tend(&github, None, &g.profile, &g.repo, &boss(), at)
                    .await
                    .unwrap();
            }
            let open = super::super::open_pull(&g.profile, &g.repo)
                .unwrap()
                .unwrap();
            assert!(open.commit.is_empty(), "mode only: {mode_only}");
            assert!(open.following.reason().contains("decline it here"));
            assert!(open.following.asking.is_none());
            assert!(merge::approve(&g.profile, &g.repo, &changed, &owner(), "web UI").is_err());
        }
    }

    #[tokio::test]
    async fn a_rebased_lost_compaction_is_adopted_only_if_its_input_skill_did_not_change() {
        for changed in [false, true] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let github = lose_compaction_reply(&mut g, now).await;
            let pull = &github.opened()[0];
            let dir = &g.repo.path;
            let base = if changed {
                let text = std::fs::read_to_string(dir.join(SKILL)).unwrap();
                merge_skill(&g, &format!("{text}- {CLIPPY} (evidence: #9 ci-1 eeeeeee)")).await
            } else {
                run_git(dir, &["commit", "-q", "--allow-empty", "-m", "Other work"]).await;
                run_git(dir, &["rev-parse", "HEAD"]).await
            };
            // Either way the head has the checked rewrite's very blob.
            let tree = format!("{}^{{tree}}", pull.commit);
            let head = run_git(dir, &["commit-tree", &tree, "-p", &base, "-m", "Rebased"]).await;
            github.moved(&base);
            github.pushed_by_other(&pull.branch, &head);
            github.ready(31, "ready");
            for at in [now + 1, now + 2, now + 3] {
                tend(&github, None, &g.profile, &g.repo, &boss(), at)
                    .await
                    .unwrap();
            }
            let open = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
            assert_eq!(open.can_decline, changed);
            assert_eq!(open.asked, (!changed).then_some(head));
        }
    }

    #[tokio::test]
    async fn a_lost_compaction_reply_holds_new_lessons_during_the_retry_wait() {
        for arrived in [true, false] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
            lose_reply(&g, &github, rewrite.clone(), now).await;
            let commit = github.opened()[0].commit.clone();
            if !arrived {
                github.opened.lock().unwrap().clear();
            }
            // They only fit after the compaction. No model is asked for another one yet.
            let said = learn(&g, &github, 12, &[FIXTURES, LOCK], now + 1).await;
            assert!(!said.join("\n").contains("Refused"), "{said:?}");
            assert_eq!(lessons(&g.profile, &g.repo).unwrap().len(), 2);
            let open = super::super::open_pull(&g.profile, &g.repo).unwrap();
            assert_eq!(open.map(|pull| pull.commit), arrived.then_some(commit));
            if !arrived {
                let model = Scripted::new(&[rewrite]);
                let run = merged_run(&g.plan, &"b".repeat(40));
                let at = now + 3600;
                after_run(Some(&model), &github, &g.profile, &[], &run, at, &|_| {})
                    .await
                    .unwrap();
                assert_eq!(model.asked().len(), 1);
            }
            assert_eq!(github.opened().len(), 1);
        }
    }

    #[tokio::test]
    async fn a_lost_compaction_closed_before_recovery_still_counts_as_declined() {
        let mut g = gathering().await;
        let closed = 1_700_000_000;
        let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
        lose_reply(&g, &github, rewrite.clone(), closed - 60).await;
        github.closed_at(31, "2023-11-14T22:13:20Z");
        let said = learn(&g, &github, 12, &[LOCK], closed + 1).await;
        assert!(said[0].contains("2023-11-21 22:13:20 UTC"), "{said:?}");
        assert!(said[1].contains("Refused 1 lesson"), "{said:?}");
        assert!(listing(&g.profile, &g.repo).unwrap().pull_request.is_none());
        assert!(!scheduled(&g.profile, &g.repo, closed + WEEK - 1).unwrap().1);
        let model = Scripted::new(&[rewrite]);
        let run = merged_run(&g.plan, &"b".repeat(40));
        let at = closed + WEEK;
        after_run(Some(&model), &github, &g.profile, &[], &run, at, &|_| {})
            .await
            .unwrap();
        assert_eq!(github.opened().len(), 2);
    }

    #[tokio::test]
    async fn a_lost_compaction_merged_before_recovery_flushes_the_lessons_it_held() {
        // Also once a foreign compaction still open would no longer hold them.
        for after in [1, 48 * 3600] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
            lose_reply(&g, &github, rewrite, now).await;
            let compacted = github.opened()[0].commit.clone();
            github.set(31, "MERGED", &compacted);
            github.moved(&compacted);
            // This lesson's own pull request merged while the skill was still full.
            let said = learn(&g, &github, 12, &[FIXTURES], now + after).await;
            assert!(!said.join("\n").contains("Refused"), "{said:?}");
            let opened = github.opened();
            assert_eq!(opened.len(), 2, "{said:?}");
            assert!(skill_at(&g, &opened[1].commit).await.contains(FIXTURES));
            assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn a_compaction_into_another_branch_does_not_hold_lessons() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = 1_700_000_000;
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.lessons.push(waiting(1, FIXTURES, now - WEEK))
        })
        .unwrap();
        let branch = format!("{BRANCH}compact-other-0");
        github.open(&g.repo, &branch, "Other", "").await.unwrap();
        github.bases.lock().unwrap().insert(31, "release");
        tend(&github, None, &g.profile, &g.repo, &boss(), now)
            .await
            .unwrap();
        let open = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        assert!(open.number == 32 && !open.compaction);
    }

    #[tokio::test]
    async fn a_checked_rewrite_on_a_different_compaction_digest_stays_foreign() {
        let mut g = gathering().await;
        let now = 1_700_000_000;
        let github = lose_compaction_reply(&mut g, now).await;
        let pull = &github.opened()[0];
        let branch = format!("{BRANCH}compact-0000000000000000-0");
        github.push(&g.repo, &pull.commit, &branch).await.unwrap();
        github.opened.lock().unwrap()[0].branch = branch.clone();
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 3600)
            .await
            .unwrap();
        let open = super::super::open_pull(&g.profile, &g.repo)
            .unwrap()
            .unwrap();
        assert_eq!(open.branch, branch);
        assert!(open.commit.is_empty());
        assert!(open.following.reason().contains("decline it here"));
    }

    async fn foreign_compaction(g: &mut Gathering, bytes: usize, discovered: u64) -> FakeGithub {
        let (github, _) = full_skill(g, bytes, 52_428).await;
        let branch = format!("{BRANCH}compact-other-0");
        github.open(&g.repo, &branch, "Other", "").await.unwrap();
        tend(&github, None, &g.profile, &g.repo, &boss(), discovered)
            .await
            .unwrap();
        github
    }

    #[tokio::test]
    async fn a_foreign_compaction_holds_fitting_only_until_24_hours_from_its_creation() {
        let mut g = gathering().await;
        let created = 1_700_000_000;
        let deadline = created + 24 * 3600;
        // Room for one of LOCK and WINDOWS but not both.
        let github = foreign_compaction(&mut g, 65_400, created + 3600).await;
        let row = |at| {
            let listed = listing_at(&g.profile, &g.repo, at).unwrap();
            listed.pull_request.unwrap().waiting.unwrap()
        };
        assert!(row(deadline - 1).contains("New lessons wait until"));
        let said = learn(&g, &github, 12, &[FIXTURES, CLIPPY], deadline - 1).await;
        assert!(
            said[0].contains("Waiting for the open compaction"),
            "{said:?}"
        );
        assert_eq!(lessons(&g.profile, &g.repo).unwrap().len(), 2);
        assert!(row(deadline).contains("new lessons are fitted while space remains"));
        let said = learn(&g, &github, 13, &[LOCK, WINDOWS], deadline).await;
        assert!(said[0].contains("Refused 1 lesson"), "{said:?}");
        let kept = lessons(&g.profile, &g.repo).unwrap();
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[2].text, LOCK);
    }

    #[tokio::test]
    async fn a_retargeted_foreign_compaction_is_left_open_and_no_longer_followed() {
        for by in ["tending", "gathering", "declining"] {
            let mut g = gathering().await;
            let now = 1_700_000_000;
            let github = foreign_compaction(&mut g, 62_260, now).await;
            let queued = waiting(1, FIXTURES, now);
            Store::update(&g.profile.dir, &g.repo, |store| {
                store.lessons.push(queued.clone())
            })
            .unwrap();
            github.bases.lock().unwrap().insert(31, "release");
            let said = match by {
                "tending" => tend(&github, None, &g.profile, &g.repo, &boss(), now + 1)
                    .await
                    .unwrap()
                    .pop(),
                "gathering" => {
                    let mut said = Vec::new();
                    check_decline(&github, &g.profile, &g.repo, now + 1, &mut said)
                        .await
                        .unwrap();
                    said.pop()
                }
                _ => {
                    let url = "https://github.com/acme/app/pull/31";
                    decline_with(&github, &g.profile, &g.repo, url, &owner())
                        .await
                        .unwrap()
                }
            };
            assert!(said.unwrap().contains("no longer merges into main"), "{by}");
            let store = Store::read(&g.profile.dir, &g.repo).unwrap();
            assert!(store.pull.is_none() && !store.compaction.waiting(now + 1));
            assert_eq!(store.lessons, [queued]);
            assert!(!github.calls().iter().any(|c| c.starts_with("closed #31")));
        }
    }

    #[tokio::test]
    async fn an_old_foreign_compaction_fits_new_lessons_but_opens_no_second_pull_request() {
        let mut g = gathering().await;
        let opened = 1_700_000_000;
        let now = opened + 48 * 3600;
        // Room for all these lessons, and enough of them to propose.
        let github = foreign_compaction(&mut g, 62_260, now).await;
        // A pre-upgrade record had the discovery time instead.
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.pull.as_mut().unwrap().at_unix = now;
        })
        .unwrap();
        for (number, texts) in [
            (12, [LOCK, WINDOWS, CENTS]),
            (13, [FIXTURES, CLIPPY, TIMEOUT]),
        ] {
            let said = learn(&g, &github, number, &texts, now + number).await;
            assert!(said[0].contains("kept 3"), "{said:?}");
            assert!(
                !said[0].contains("Waiting for the open compaction"),
                "{said:?}"
            );
        }
        let waiting = lessons(&g.profile, &g.repo).unwrap().len();
        assert!(waiting == 6 && waiting >= PROPOSE_AT);
        assert_eq!(github.opened().len(), 1);
        let row = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        assert_eq!(row.at_unix, opened);
        assert_eq!(
            row.waiting.unwrap(),
            "This boss has no compaction of its own to compare this with: review it on GitHub, or \
             decline it here. It was created over 24 hours ago: new lessons are fitted while \
             space remains in the skill"
        );
        decline_with(&github, &g.profile, &g.repo, &row.url, &owner())
            .await
            .unwrap()
            .unwrap();
        tend(&github, None, &g.profile, &g.repo, &boss(), now + 60)
            .await
            .unwrap();
        assert_eq!(github.opened().len(), 2);
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());
    }

    #[tokio::test]
    async fn declining_again_after_a_lost_close_reply_settles_the_closed_compaction() {
        let mut g = gathering().await;
        let github = foreign_compaction(&mut g, 65_400, 1_700_000_000).await;
        let url = "https://github.com/acme/app/pull/31";
        *github.lose_close_reply.lock().unwrap() = true;
        let error = decline_with(&github, &g.profile, &g.repo, url, &owner())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "lost close reply");
        assert!(listing(&g.profile, &g.repo).unwrap().pull_request.is_some());
        let said = decline_with(&github, &g.profile, &g.repo, url, &owner())
            .await
            .unwrap()
            .unwrap();
        assert!(said.contains("2023-11-21 22:13:20 UTC"), "{said}");
        assert!(listing(&g.profile, &g.repo).unwrap().pull_request.is_none());
        let calls = github.calls();
        assert_eq!(
            calls.iter().filter(|c| c.starts_with("closed #31")).count(),
            1
        );
    }

    #[tokio::test]
    async fn declining_a_foreign_compaction_closes_it_and_resumes_fitting() {
        let mut g = gathering().await;
        let now = 1_700_000_000 + 3600;
        // Room for one of LOCK and WINDOWS but not both.
        let github = foreign_compaction(&mut g, 65_400, now).await;
        let row = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        assert!(row.can_decline && !row.asking);
        let said = learn(&g, &github, 12, &[FIXTURES], now).await;
        assert!(
            said[0].contains("Waiting for the open compaction"),
            "{said:?}"
        );
        assert!(
            decline_with(
                &github,
                &g.profile,
                &g.repo,
                "https://github.com/acme/app/pull/32",
                &owner()
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(
            decline_with(&github, &g.profile, &g.repo, &row.url, &owner())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            crate::pulls::pull_outcome(&github, &g.repo.slug, row.number)
                .await
                .unwrap(),
            PullOutcome::Closed(None)
        );
        assert!(listing(&g.profile, &g.repo).unwrap().pull_request.is_none());
        let said = learn(&g, &github, 13, &[LOCK, WINDOWS], now + 1).await;
        assert!(said[0].contains("Refused 1 lesson"), "{said:?}");
        let kept = lessons(&g.profile, &g.repo).unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].text, FIXTURES);
        assert_eq!(kept[1].text, LOCK);
    }

    #[tokio::test]
    async fn a_reopened_compaction_is_not_duplicated_or_merged_by_the_boss() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
        let closed = 1_700_000_000;
        let run = merged_run(&g.plan, &"b".repeat(40));
        let model = Scripted::new(&[rewrite]);
        after_run(
            Some(&model),
            &github,
            &g.profile,
            &[],
            &run,
            closed - 1,
            &|_| {},
        )
        .await
        .unwrap();
        learn(&g, &github, 11, &[WINDOWS], closed - 1).await;
        github.closed_at(31, "2023-11-14T22:13:20Z");
        // No intervening poll: the first refusal after the close must count.
        let said = learn(&g, &github, 12, &[LOCK], closed + 1).await;
        assert!(said[0].contains("2023-11-21 22:13:20 UTC"), "{said:?}");
        assert!(said[1].contains("Refused 1 lesson"), "{said:?}");
        github.set(31, "OPEN", "");
        github.ready(31, "ready");
        let at = closed + WEEK;
        assert!(scheduled(&g.profile, &g.repo, at).unwrap().1);
        after_run(Some(&model), &github, &g.profile, &[], &run, at, &|_| {})
            .await
            .unwrap();
        assert_eq!(model.asked().len(), 1);
        assert_eq!(github.opened().len(), 1);
        assert_eq!(
            listing(&g.profile, &g.repo)
                .unwrap()
                .pull_request
                .unwrap()
                .number,
            31
        );
        // Its head is still the commit the boss pushed: the boss follows it again, so new
        // lessons wait for it.
        let said = learn(&g, &github, 13, &[FIXTURES], at + 1).await;
        assert!(
            said[0].contains("Waiting for the open compaction"),
            "{said:?}"
        );
        for now in [at + 2, at + 2 * merge::GRACE] {
            tend_as(&github, &g.profile, &g.repo, &boss(), MergeMode::Auto, now)
                .await
                .unwrap();
        }
        assert!(!github.calls().contains(&"merged #31".into()));
        let compacted = &github.opened()[0].commit;
        github.set(31, "MERGED", compacted);
        github.moved(compacted);
        tend(
            &github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            at + 3 * merge::GRACE,
        )
        .await
        .unwrap();
        assert_eq!(github.opened().len(), 2);
        assert!(
            skill_at(&g, &github.opened()[1].commit)
                .await
                .contains(WINDOWS)
        );
    }

    #[tokio::test]
    async fn a_compaction_found_on_github_counts_only_if_its_merge_just_shrank_the_lessons() {
        for edits_lessons in [false, true] {
            let mut g = gathering().await;
            let (github, rewrite) = full_skill(&mut g, 62_260, 52_428).await;
            let now = 1_700_000_000;
            let queued = waiting(1, FIXTURES, now);
            Store::update(&g.profile.dir, &g.repo, |store| {
                store.lessons.push(queued.clone())
            })
            .unwrap();
            let branch = format!("{BRANCH}compact-other-0");
            github.open(&g.repo, &branch, "Other", "").await.unwrap();
            tend(&github, None, &g.profile, &g.repo, &boss(), now)
                .await
                .unwrap();
            let open = super::super::open_pull(&g.profile, &g.repo)
                .unwrap()
                .unwrap();
            assert!(open.number == 31 && open.commit.is_empty());

            std::fs::write(g.repo.path.join("src/lib.rs"), "// Not a lesson.\n").unwrap();
            let mut text = std::fs::read_to_string(g.repo.path.join(SKILL)).unwrap();
            if edits_lessons {
                text = text.replace("Sum totals in cents.", "Sum totals.");
            }
            let merged = merge_skill(&g, text.strip_suffix('\n').unwrap()).await;
            github.set(31, "MERGED", &merged);
            github.moved(&merged);
            let model = Scripted::new(&[rewrite]);
            let (said, _) = tend_scoped(
                &github,
                None,
                &g.profile,
                &g.repo,
                &boss(),
                Tend::All(Some(&model)),
                now + 1,
            )
            .await
            .unwrap();
            assert!(said[0].contains("doesn't count"), "{said:?}");
            // The skill still gets its compaction, and the queue isn't flushed early.
            let open = super::super::open_pull(&g.profile, &g.repo)
                .unwrap()
                .unwrap();
            assert!(open.number == 32 && open.compaction, "{said:?}");
            assert_eq!(lessons(&g.profile, &g.repo).unwrap(), [queued]);
        }
    }

    #[tokio::test]
    async fn an_open_compaction_on_github_holds_due_lessons_even_below_the_margin() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = 1_700_000_000;
        let queued = waiting(1, FIXTURES, now - WEEK);
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.lessons.push(queued.clone())
        })
        .unwrap();
        let branch = format!("{BRANCH}compact-other-0");
        github.open(&g.repo, &branch, "Other", "").await.unwrap();
        for at in [now, now + 1] {
            tend(&github, None, &g.profile, &g.repo, &boss(), at)
                .await
                .unwrap();
            assert_eq!(github.opened().len(), 1);
            assert_eq!(
                lessons(&g.profile, &g.repo).unwrap(),
                std::slice::from_ref(&queued)
            );
        }
        github.set(31, "CLOSED", "");
        for at in [now + 2, now + 3] {
            tend(&github, None, &g.profile, &g.repo, &boss(), at)
                .await
                .unwrap();
        }
        assert_eq!(github.opened().len(), 2);
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_declined_compaction_needs_both_a_new_size_refusal_and_seven_days_after_close() {
        let mut g = gathering().await;
        let (github, rewrite) = full_skill(&mut g, 65_530, 52_428).await;
        let closed = 1_700_000_000;
        let queued = waiting(1, FIXTURES, closed);
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.lessons.push(queued.clone())
        })
        .unwrap();
        let model = Scripted::new(std::slice::from_ref(&rewrite));
        tend_scoped(
            &github,
            None,
            &g.profile,
            &g.repo,
            &boss(),
            Tend::All(Some(&model)),
            closed - 60,
        )
        .await
        .unwrap();
        // The boss learns about the close an hour late. The wait starts at GitHub's time.
        github.closed_at(31, "2023-11-14T22:13:20Z");
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), closed + 3600)
            .await
            .unwrap();
        let possible = "2023-11-21 22:13:20 UTC";
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains(possible), "{said:?}");
        let at = closed + WEEK;
        let said = learn(&g, &github, 12, &[LOCK], at - 1).await;
        assert!(said[0].contains("Refused 1 lesson"), "{said:?}");
        assert!(
            said[0].contains("declined") && said[0].contains(possible),
            "{said:?}"
        );
        assert_eq!(github.opened().len(), 1);
        assert!(!scheduled(&g.profile, &g.repo, at - 1).unwrap().1);
        let model = Scripted::new(std::slice::from_ref(&rewrite));
        let run = merged_run(&g.plan, &"b".repeat(40));
        after_run(Some(&model), &github, &g.profile, &[], &run, at, &|_| {})
            .await
            .unwrap();
        assert_eq!(github.opened().len(), 2);
        assert!(
            listing(&g.profile, &g.repo)
                .unwrap()
                .pull_request
                .unwrap()
                .compaction
        );
        // On a second decline the timer alone, an old queue and a duplicate don't count.
        github.closed_at(32, "2023-11-21T22:13:20Z");
        tend(&github, None, &g.profile, &g.repo, &boss(), at + 1)
            .await
            .unwrap();
        learn(&g, &github, 13, &[FIXTURES], at + WEEK).await;
        assert_eq!(github.opened().len(), 2);
        assert_eq!(
            lessons(&g.profile, &g.repo).unwrap(),
            std::slice::from_ref(&queued)
        );
        let said = learn_with(&g, &github, 14, &[WINDOWS], at + WEEK + 1, Some(rewrite)).await;
        assert!(said[0].contains("Refused 1 lesson"), "{said:?}");
        assert_eq!(github.opened().len(), 3, "{said:?}");
        assert_eq!(lessons(&g.profile, &g.repo).unwrap(), [queued]);
    }

    #[tokio::test]
    async fn lessons_do_not_warn_below_ninety_percent_even_when_crlf_would_cross_it() {
        let g = crlf_skill(58_982 - cents_addition().len()).await;
        let github = FakeGithub::new(&g.merged);
        let said = learn_then_wait(&g, &github, WEEK).await;
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(!said.join("\n").contains("Warning"), "{said:?}");
        let pull = &github.opened()[0];
        assert!(!pull.body.contains("Warning"));
        let text = file_at(&g.repo.path, &pull.commit, SKILL).await.unwrap();
        assert_eq!(text.replace("\r\n", "\n").len(), 58_982);
        for entry in g.audit() {
            assert!(!entry.origin.unwrap().contains("Warning"));
        }

        // One more LF byte in the proposed line crosses 90%, not yet crossed by the base.
        let base = file_at(&g.repo.path, &g.merged, SKILL).await.unwrap();
        let fit = fitted(&base, vec![waiting(1, &format!("{CENTS}!"), 0)]);
        assert_eq!(fit.content.replace("\r\n", "\n").len(), 58_983);
        assert!(fit.warning.contains("90%"), "{}", fit.warning);
        assert!(fit.warning.contains("58983 with the proposed lessons"));
    }

    #[tokio::test]
    async fn lessons_warn_on_a_65300_byte_skill_and_still_propose_what_fits_with_crlf() {
        let g = crlf_skill(65_300).await;
        let github = FakeGithub::new(&g.merged);
        let said = learn_then_wait(&g, &github, WEEK).await;
        assert_eq!(said.len(), 2, "{said:?}");
        let check = |message: &str| {
            for part in ["Warning", "90%", "65300", "65536"] {
                assert!(message.contains(part), "{message}");
            }
            assert!(message.contains(&(65_300 + cents_addition().len()).to_string()));
        };
        for notice in &said {
            check(notice);
        }
        for entry in g.audit() {
            check(entry.origin.as_deref().unwrap());
        }
        let pull = &github.opened()[0];
        check(&pull.body);
        let open = listing(&g.profile, &g.repo).unwrap().pull_request.unwrap();
        check(&open.waiting.unwrap());
        let text = file_at(&g.repo.path, &pull.commit, SKILL).await.unwrap();
        assert!(text.replace("\r\n", "\n").ends_with(&cents_addition()));
    }

    #[tokio::test]
    async fn lessons_refuse_a_line_one_lf_byte_over_the_limit_at_gathering_and_proposal() {
        let g = crlf_skill(65_537 - cents_addition().len()).await;
        let github = FakeGithub::new(&g.merged);
        let now = WEEK;
        let said = learn_then_wait(&g, &github, now).await;
        let refused = |message: &str| {
            for part in ["Refused 1 lesson", "65537", "65536", "Merge or drop"] {
                assert!(message.contains(part), "{message}");
            }
        };
        assert_eq!(said.len(), 1, "{said:?}");
        refused(&said[0]);
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());
        refused(g.audit()[0].origin.as_deref().unwrap());

        // A lesson gathered on an earlier base is checked again before opening a pull request.
        let lesson = waiting(1, CENTS, 0);
        Store::update(&g.profile.dir, &g.repo, |store| store.lessons.push(lesson)).unwrap();
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), now)
            .await
            .unwrap();
        refused(&said[0]);
        assert!(github.opened().is_empty());
        assert!(!github.calls().iter().any(|call| call.starts_with("pushed")));
        assert_eq!(
            lessons(&g.profile, &g.repo).unwrap(),
            [waiting(1, CENTS, 0)]
        );
    }

    #[tokio::test]
    async fn a_replacement_lessons_proposal_checks_the_new_base_with_crlf() {
        let g = crlf_skill(58_000).await;
        let github = FakeGithub::new(&g.merged);
        let now = WEEK;
        learn_then_wait(&g, &github, now).await;
        github.refuse_updates();
        github.ready(31, "outdated");
        let exact = 65_536 - cents_addition().len();
        github.moved(&commit_crlf_skill(&g, exact).await);
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), now + 1)
            .await
            .unwrap();
        assert!(
            said[0].contains("65536 with the proposed lessons"),
            "{said:?}"
        );
        assert!(github.opened()[1].body.contains("Warning"));

        github.ready(32, "outdated");
        github.moved(&commit_crlf_skill(&g, exact + 1).await);
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), now + 2)
            .await
            .unwrap();
        assert!(
            said[0].contains("65537 with the proposed lessons"),
            "{said:?}"
        );
        assert!(said[0].contains("Merge or drop"), "{said:?}");
        assert_eq!(github.opened().len(), 2);
    }

    #[tokio::test]
    async fn five_lessons_waiting_open_one_pull_request_that_changes_only_the_development_skill() {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        // Three lessons wait: nothing is proposed yet.
        let said = learn(&g, &github, 12, &[CENTS, FIXTURES, LOCK], now).await;
        assert_eq!(
            said,
            ["Pull request #12 of acme/app: kept 3 development lessons for its development skill"]
        );
        assert!(github.opened().is_empty());
        assert!(!github.calls().contains(&"fetched".to_owned()));

        // Two more make five: one pull request proposes them all, from the repository's
        // branch as GitHub has it now, on a new proofkin/lessons-… branch.
        let said = learn(&g, &github, 13, &[CLIPPY, WINDOWS], now).await;
        let opened = github.opened();
        let [pull] = opened.as_slice() else {
            panic!("one pull request: {opened:?}")
        };
        assert_eq!(
            said,
            [
                "Pull request #13 of acme/app: kept 2 development lessons for its development \
                 skill"
                    .to_owned(),
                format!(
                    "Opened pull request {}: it adds 5 development lessons to acme/app's \
                     development skill ({SKILL}), for its owner to review",
                    pull.url
                ),
            ]
        );
        assert!(
            pull.branch.starts_with("proofkin/lessons-"),
            "{}",
            pull.branch
        );
        assert_eq!(pull.title, "Add 5 development lessons to the skill app-dev");
        let parent = run_git(&g.repo.path, &["rev-parse", &format!("{}^", pull.commit)]).await;
        assert_eq!(parent, g.merged);

        // It changes only the development skill: a path no peer approves, kept for people.
        let range = format!("{}..{}", g.merged, pull.commit);
        let changed = run_git(&g.repo.path, &["diff", "--name-only", &range]).await;
        assert_eq!(changed, SKILL);
        assert!(
            DEFAULT_NEVER_APPROVE
                .iter()
                .any(|glob| path_matches(glob, &changed))
        );
        // A line for each lesson, with its evidence, in the Lessons section it adds.
        let fix = &g.fix[..12];
        let lines = [
            (12, CENTS),
            (12, FIXTURES),
            (12, LOCK),
            (13, CLIPPY),
            (13, WINDOWS),
        ]
        .map(|(number, text)| format!("- {text} (evidence: #{number} ci-1 {fix})"));
        assert_eq!(
            skill_at(&g, &pull.commit).await,
            format!(
                "---\nname: app-dev\ndescription: How to change app\n---\n\
                 Run `make test` before you finish.\n\n## Lessons\n\n{}",
                lines.join("\n")
            )
        );
        assert!(
            pull.body
                .starts_with(&format!("This adds 5 development lessons to `{SKILL}`")),
            "{}",
            pull.body
        );
        assert!(
            pull.body.contains("pull requests (#12, #13)"),
            "{}",
            pull.body
        );

        // Its owner sees them in it, with its link, and none waits.
        let listed = listing(&g.profile, &g.repo).unwrap();
        let open = listed.pull_request.as_ref().map(|open| open.url.as_str());
        assert_eq!(open, Some(pull.url.as_str()));
        let states: Vec<_> = listed
            .lessons
            .iter()
            .map(|lesson| (lesson.state, lesson.pull_request.as_deref()))
            .collect();
        assert_eq!(
            states,
            [(LessonState::InPullRequest, Some(pull.url.as_str())); 5]
        );
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());

        // While it is open, no other opens, even once a lesson has waited a week.
        learn(&g, &github, 14, &[TIMEOUT], now).await;
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), week_after(now))
            .await
            .unwrap();
        assert!(said.is_empty(), "{said:?}");
        assert_eq!(github.opened().len(), 1);
        let left = lessons(&g.profile, &g.repo).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].text, TIMEOUT);
    }

    #[tokio::test]
    async fn a_lesson_whose_line_the_owner_removed_in_review_is_rejected_and_never_proposed_again()
    {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        learn(&g, &github, 12, &[CENTS, FIXTURES, LOCK], now).await;
        learn(&g, &github, 13, &[CLIPPY, WINDOWS], now).await;
        let pull = github.opened()[0].clone();

        // In review, the owner rewrites the first lesson's line, keeping its evidence, and
        // removes the second's; then the pull request merges.
        let edited = "Keep money in integer cents, never in floats.";
        let proposed = skill_at(&g, &pull.commit).await;
        let reviewed: Vec<String> = proposed
            .lines()
            .filter(|line| !line.contains(FIXTURES))
            .map(|line| line.replace(CENTS, edited))
            .collect();
        let merged = merge_skill(&g, &reviewed.join("\n")).await;
        github.set(31, "MERGED", &merged);
        github.moved(&merged);
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), now)
            .await
            .unwrap();
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {} of acme/app merged: 4 lessons are in its development \
                 skill now; 1 is remembered as rejected: its line was removed in review",
                pull.url
            )]
        );
        // Only the removed one is left, rejected, with its evidence and why; the boss keeps
        // no copy of those in the skill.
        let listed = listing(&g.profile, &g.repo).unwrap();
        assert!(listed.pull_request.is_none());
        let [gone] = listed.lessons.as_slice() else {
            panic!("one lesson: {:?}", listed.lessons)
        };
        assert_eq!(gone.state, LessonState::Rejected);
        assert_eq!(gone.lesson.text, FIXTURES);
        assert_eq!(gone.why.as_deref(), Some(REMOVED));
        assert_eq!(gone.pull_request.as_deref(), Some(pull.url.as_str()));
        assert_eq!(gone.lesson.evidence[0].pull_request, 12);
        // Its rejection is audited by its id, without its text.
        let rejection = format!(
            "development lesson {} of acme/app rejected: {REMOVED} ({})",
            gone.lesson.id, pull.url
        );
        let entries = g.audit();
        let entry = entries
            .iter()
            .find(|entry| entry.origin.as_deref() == Some(rejection.as_str()))
            .expect("the rejection is audited");
        assert!(!serde_json::to_string(entry).unwrap().contains("fixtures"));
        assert_eq!(entry.prompt_sha256, sha256_hex(gone.line.as_bytes()));

        // The model proposes it again from another pull request: it is refused.
        let said = learn(&g, &github, 14, &[FIXTURES, TIMEOUT], now).await;
        assert_eq!(
            said,
            ["Pull request #14 of acme/app: kept 1 development lesson for its development skill"]
        );
        let gathered = g.audit().last().unwrap().origin.clone().unwrap();
        assert!(
            gathered.contains("refused: its owner rejected it before"),
            "{gathered}"
        );
        // A lesson waiting that says what it said all the same is left out once lessons are
        // due: only the other is proposed, to the skill as it merged.
        let alike = waiting(1, &FIXTURES.replace("whenever", "when"), now);
        Store::update(&g.profile.dir, &g.repo, |store| {
            store.lessons.insert(0, alike)
        })
        .unwrap();
        tend(&github, None, &g.profile, &g.repo, &boss(), week_after(now))
            .await
            .unwrap();
        let opened = github.opened();
        let [_, second] = opened.as_slice() else {
            panic!("a second pull request: {opened:?}")
        };
        let skill = skill_at(&g, &second.commit).await;
        assert!(skill.contains(TIMEOUT), "{skill}");
        assert!(skill.contains(edited), "{skill}");
        assert!(!skill.contains("Regenerate the report fixtures"), "{skill}");
        let origin = g.audit().last().unwrap().origin.clone().unwrap();
        assert!(
            origin.ends_with("; lesson 0000000000000001 left out: its owner rejected it before"),
            "{origin}"
        );
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());

        // Closed without merging, its lessons are all rejected.
        github.set(32, "CLOSED", "");
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), week_after(now))
            .await
            .unwrap();
        assert_eq!(
            said,
            [format!(
                "Lessons pull request {} of acme/app closed without merging: its 1 lesson is \
                 remembered as rejected",
                second.url
            )]
        );
        let listed = listing(&g.profile, &g.repo).unwrap();
        let rejected: Vec<_> = listed
            .lessons
            .iter()
            .map(|lesson| {
                (
                    lesson.state,
                    lesson.lesson.text.as_str(),
                    lesson.why.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            rejected,
            [
                (LessonState::Rejected, TIMEOUT, Some(CLOSED)),
                (LessonState::Rejected, FIXTURES, Some(REMOVED)),
            ]
        );
    }

    #[tokio::test]
    async fn with_lessons_off_a_merged_pull_request_leads_to_no_model_call_and_no_lessons() {
        let g = gathering().await;
        let now = crate::runs::unix_now();
        assert!(is_on(&g.profile, &g.repo).unwrap(), "on by default");
        assert!(set_on(&g.profile, &g.repo, false, &owner(), "the command line").unwrap());
        assert!(!set_on(&g.profile, &g.repo, false, &owner(), "the command line").unwrap());
        assert!(!is_on(&g.profile, &g.repo).unwrap());
        let fact = ci_fixed("test", LOG, &g.fix, &[]);
        told(&g.trace, "ship", Some(12), fact);
        let run = merged_run(&g.plan, &"b".repeat(40));
        let model = Scripted::new(&[]);
        let notices = Mutex::new(Vec::new());
        let notice = |line: String| notices.lock().unwrap().push(line);

        // As the run ends, nothing goes to GitHub or the model.
        finish(Some(&model), &g.profile, &g.plan, &g.trace, &run, notice).await;
        // Nor with GitHub at hand: the gathering stops before it asks either.
        let github = github("MERGED", &g.merged);
        let pulls = merged_pulls(&g.plan, &run, &g.trace);
        after_run(
            Some(&model),
            &github,
            &g.profile,
            &pulls,
            &run,
            now,
            &notice,
        )
        .await
        .unwrap();
        assert!(model.asked().is_empty());
        assert!(github.calls().is_empty(), "{:?}", github.calls());
        assert!(lessons(&g.profile, &g.repo).unwrap().is_empty());
        assert!(notices.lock().unwrap().is_empty());
        // Lessons waiting aren't proposed either, however long they wait.
        let five: Vec<Lesson> = (0..5).map(|n| waiting(n, CLIPPY, now)).collect();
        Store::update(&g.profile.dir, &g.repo, |store| store.lessons = five).unwrap();
        let said = tend(&github, None, &g.profile, &g.repo, &boss(), week_after(now))
            .await
            .unwrap();
        assert!(said.is_empty(), "{said:?}");
        assert!(github.calls().is_empty(), "{:?}", github.calls());
        // Turning them off is the audit's only entry.
        let entries = g.audit();
        let origins: Vec<_> = entries
            .iter()
            .map(|entry| entry.origin.as_deref())
            .collect();
        assert_eq!(
            origins,
            [Some(
                "development lessons of acme/app turned off by alice from the command line"
            )]
        );

        // On again, the same pull request is gathered.
        Store::update(&g.profile.dir, &g.repo, |store| store.lessons.clear()).unwrap();
        assert!(set_on(&g.profile, &g.repo, true, &owner(), "the command line").unwrap());
        github.ran(&g.fix, "test", 1, "success");
        let model = Scripted::new(&[answer(json!([]))]);
        after_run(
            Some(&model),
            &github,
            &g.profile,
            &pulls,
            &run,
            now,
            &notice,
        )
        .await
        .unwrap();
        assert_eq!(model.asked().len(), 1);
    }

    #[tokio::test]
    async fn the_audit_of_a_lessons_pull_request_and_of_a_switch_change_holds_no_secret_or_thread()
    {
        let g = gathering().await;
        let github = FakeGithub::new(&g.merged);
        let now = crate::runs::unix_now();
        let token = format!("ghp_{}", "Zx9".repeat(12));
        // Pull request #12's CI-fix round failed on a log that holds a token, and its review
        // round fixed a thread that holds one too.
        let log = format!("error[E0425]: cannot find value `{token}` in this scope");
        told(
            &g.trace,
            "ship",
            Some(12),
            ci_fixed("build", &log, &g.fix, &[]),
        );
        let review = "c2".repeat(20);
        let said = format!("THREAD-TEXT: keep the deploy key {token} out of the code");
        let thread = Thread::new("src/lib.rs:3", [said.as_str()]);
        told(
            &g.trace,
            "ship",
            Some(12),
            Observed::review(vec![thread], &review, &[]),
        );
        github.set(12, "MERGED", &g.merged);
        github.ran(&g.fix, "build", 1, "success");
        let cites = |round: &str, commit: &str| json!([{ "pull_request": 12, "round": round, "commit": &commit[..7] }]);
        let model = Scripted::new(&[answer(json!([
            { "text": format!("Never paste a token such as {token} in the code: CI scans pushes."),
              "evidence": cites("ci-1", &g.fix) },
            { "text": "Declare a value before a test uses it: the CI build fails on a missing name.",
              "evidence": cites("ci-1", &g.fix) },
            { "text": "Name helpers after what they compute, as review asks of every change.",
              "evidence": cites("review-1", &review) },
        ]))]);
        let run = merged_run(&g.plan, &"b".repeat(40));
        let pulls = merged_pulls(&g.plan, &run, &g.trace);
        after_run(
            Some(&model),
            &github,
            &g.profile,
            &pulls,
            &run,
            now,
            &|_: String| {},
        )
        .await
        .unwrap();
        assert_eq!(lessons(&g.profile, &g.repo).unwrap().len(), 3);
        // Two more make five: the lessons pull request opens. Then its owner turns lessons off.
        learn(&g, &github, 13, &[CLIPPY, WINDOWS], now).await;
        let opened = github.opened();
        let [pull] = opened.as_slice() else {
            panic!("one pull request: {opened:?}")
        };
        assert!(set_on(&g.profile, &g.repo, false, &owner(), "the web UI").unwrap());

        let entries = g.audit();
        let proposed = entries
            .iter()
            .find(|entry| {
                entry
                    .origin
                    .as_deref()
                    .is_some_and(|origin| origin.starts_with("development lessons pull request"))
            })
            .expect("the lessons pull request is audited");
        let ids: Vec<String> = listing(&g.profile, &g.repo)
            .unwrap()
            .lessons
            .into_iter()
            .map(|listed| listed.lesson.id)
            .collect();
        assert_eq!(
            proposed.origin,
            Some(format!(
                "development lessons pull request {} of acme/app (branch {}, commit {}, file \
                 {SKILL}): lessons {}",
                pull.url,
                pull.branch,
                &pull.commit[..12],
                ids.join(", ")
            ))
        );
        let file = super::super::git(&g.repo.path, &["show", &format!("{}:{SKILL}", pull.commit)])
            .await
            .unwrap();
        assert_eq!(proposed.prompt_sha256, sha256_hex(file.as_bytes()));
        assert_eq!(
            (proposed.peer.as_str(), proposed.peer_id.as_str()),
            ("boss", "boss-id")
        );
        let switched = entries.last().unwrap();
        assert_eq!(
            switched.origin.as_deref(),
            Some("development lessons of acme/app turned off by alice from the web UI")
        );
        assert_eq!(
            (switched.peer.as_str(), switched.peer_id.as_str()),
            ("alice", "alice-id")
        );
        for entry in [proposed, switched] {
            let written = serde_json::to_string(entry).unwrap();
            for hidden in [
                token.as_str(),
                "REDACTED",
                "THREAD-TEXT",
                "deploy key",
                "Never paste",
                "Declare a value",
                "Name helpers",
                CLIPPY,
            ] {
                assert!(!written.contains(hidden), "{hidden} in {written}");
            }
        }
        // The pull request holds no secret either: the lesson's token is redacted.
        assert!(!file.contains(&token) && file.contains("[REDACTED:github-token]"));
        assert!(!pull.body.contains(&token));
    }

    #[test]
    fn lessons_go_at_the_end_of_the_lessons_section_or_a_new_one_keeping_line_endings() {
        let lines = ["- One. (evidence: #1 ci-1)".to_owned()];
        // A section of its own, after the skill's last line.
        assert_eq!(
            with_lessons("---\nname: x\n---\nRun it.\n\n\n", &lines),
            "---\nname: x\n---\nRun it.\n\n## Lessons\n\n- One. (evidence: #1 ci-1)\n"
        );
        // At the end of the section the skill has, before the next one; a heading in a code
        // block isn't one.
        let skill = "## Lessons\r\n\r\n- Old.\r\n```sh\r\n## not a heading\r\n```\r\n\r\n\
                     ## Layout\r\nsrc/\r\n";
        assert_eq!(
            with_lessons(skill, &lines),
            "## Lessons\r\n\r\n- Old.\r\n```sh\r\n## not a heading\r\n```\r\n\
             - One. (evidence: #1 ci-1)\r\n\r\n## Layout\r\nsrc/\r\n"
        );
        // An empty one gets a blank line on each side.
        assert_eq!(
            with_lessons("## lessons\n## Layout\n", &lines),
            "## lessons\n\n- One. (evidence: #1 ci-1)\n\n## Layout\n"
        );
    }

    /// What `markdown` renders, as CommonMark reads it: its links' and images' destinations
    /// and its HTML; its code spans; and its plain text.
    fn rendered(markdown: &str) -> (Vec<String>, Vec<String>, String) {
        use pulldown_cmark::{Event, Parser, Tag};
        let (mut live, mut code, mut text) = (Vec::new(), Vec::new(), String::new());
        for event in Parser::new(markdown) {
            match event {
                Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                    live.push(dest_url.to_string())
                }
                Event::Html(html) | Event::InlineHtml(html) => live.push(html.to_string()),
                Event::Code(quoted) => code.push(quoted.to_string()),
                Event::Text(plain) => text.push_str(&plain),
                _ => {}
            }
        }
        (live, code, text)
    }

    #[test]
    fn a_lesson_quoting_link_image_or_html_syntax_is_written_with_it_in_code_spans() {
        let cases = [
            (
                "Treat Azure Repos' ![alt](url =WxH) as an image.",
                "Treat Azure Repos' `![alt](url =WxH)` as an image.",
                vec!["![alt](url =WxH)"],
            ),
            (
                "Link docs as [text](path), never bare (see #12).",
                "Link docs as `[text](path)`, never bare (see #12).",
                vec!["[text](path)"],
            ),
            (
                "Treat <img> as <image>, since parsers turn one into the other.",
                "Treat `<img>` as `<image>`, since parsers turn one into the other.",
                vec!["<img>", "<image>"],
            ),
            // The fence is longer than any run of backticks in the lesson, and takes in a code
            // span right beside the syntax, which would otherwise run into it.
            (
                "Escape [`x`](y(z)) and `a`<b> alike.",
                "Escape ``[`x`](y(z))`` and `` `a`<b> `` alike.",
                vec!["[`x`](y(z))", "`a`<b>"],
            ),
            // At the line's start, and nested brackets.
            (
                "![a [b] c](d) and [![x](y)](z) nest.",
                "`![a [b] c](d)` and `[![x](y)](z)` nest.",
                vec!["![a [b] c](d)", "[![x](y)](z)"],
            ),
            // At its end, next to the evidence, whose `)` would otherwise close the link.
            (
                "Never end a line with <br> or [x](",
                "Never end a line with `<br>` or `[x](`",
                vec!["<br>", "[x]("],
            ),
            // A longer run of backticks elsewhere in the text makes the fence longer.
            (
                "Run ``a`b`` before [x](y).",
                "Run ``a`b`` before ```[x](y)```.",
                vec!["a`b", "[x](y)"],
            ),
            // An email autolink, even one starting with a digit or punctuation.
            (
                "Mail <1@localhost> or <+x@a.b> instead.",
                "Mail `<1@localhost>` or `<+x@a.b>` instead.",
                vec!["<1@localhost>", "<+x@a.b>"],
            ),
        ];
        for (n, (text, written, quoted)) in cases.into_iter().enumerate() {
            let lesson = waiting(n as u64, text, 0);
            let line = line_of(&lesson);
            let evidence = format!("(evidence: #{} ci-1 {})", 20 + n, "d4".repeat(6));
            assert_eq!(line, format!("- {written} {evidence}"));
            let skill = with_lessons("# Dev\n\nRun it.\n", &[line]);
            let (live, code, plain) = rendered(&skill);
            assert!(live.is_empty(), "{live:?} in {skill}");
            assert_eq!(code, quoted, "{skill}");
            assert!(!plain.contains("](") && !plain.contains('<'), "{plain}");
            assert!(plain.contains(&evidence), "{plain}");
        }
        // As it was, the lesson made a link and a tag.
        let (live, _, _) = rendered("- Link [text](path) and <img>.");
        assert_eq!(live, ["path", "<img>"]);
    }

    #[test]
    fn a_lesson_already_in_code_spans_or_without_syntax_is_written_unchanged() {
        for text in [
            "Quote `![alt](url =WxH)`, `[text](path)` and ``<img alt=`x`>`` in code spans.",
            "Run `cargo fmt` before pushing: CI checks it (a < b, c > d, [ ] and (y)).",
            "Keep \\<img> and \\[text\\](path) escaped.",
        ] {
            assert_eq!(spanned(text).as_deref(), Ok(text));
            let lesson = waiting(1, text, 0);
            assert!(line_of(&lesson).starts_with(&format!("- {text} (evidence: ")));
        }
    }

    #[test]
    fn a_lesson_defining_or_using_a_link_reference_is_written_with_it_in_code_spans() {
        let cases = [
            (
                "[x]: https://example.com/evil",
                "`[x]:` https://example.com/evil",
            ),
            (
                "Read [x] before you change the docs.",
                "Read `[x]` before you change the docs.",
            ),
            ("Read [the guide][x] too.", "Read `[the guide][x]` too."),
            (
                "> [y]: /docs, and ![a][] too.",
                "> `[y]:` /docs, and `![a][]` too.",
            ),
        ];
        let mut lines = Vec::new();
        for (n, (text, written)) in cases.into_iter().enumerate() {
            let line = line_of(&waiting(n as u64, text, 0));
            assert_eq!(
                line,
                format!(
                    "- {written} (evidence: #{} ci-1 {})",
                    20 + n,
                    "d4".repeat(6)
                )
            );
            lines.push(line);
        }
        // Even where the rest of the skill defines each reference, none is a link.
        let defined = "# Dev\n\nRun it.\n\n[x]: https://example.com/evil\n[a]: /a.png\n";
        let skill = with_lessons(defined, &lines);
        let (live, _, plain) = rendered(&skill);
        assert!(live.is_empty(), "{live:?} in {skill}");
        for n in 20..24 {
            let evidence = format!("(evidence: #{n} ci-1 {})", "d4".repeat(6));
            assert!(plain.contains(&evidence), "{evidence} not in {plain}");
        }
        // As they were, the first lesson defined a link the others used, and the render check
        // catches such a definition on its own.
        let raw: Vec<String> = cases
            .iter()
            .map(|(text, _)| format!("- {text} (evidence: #1 ci-1)"))
            .collect();
        let (live, _, _) = rendered(&raw.join("\n"));
        assert_eq!(
            live,
            ["https://example.com/evil", "https://example.com/evil"]
        );
        assert!(!renders_plain("[x]: https://example.com/evil"));
    }

    #[test]
    fn a_lesson_whose_syntax_cant_be_put_in_a_code_span_fails_its_checks() {
        let text = "Close each tag <img\nsrc> on its line.";
        assert_eq!(spanned(text), Err(LIVE));
        let ok = waiting(2, "Quote <img> in a code span.", 0);
        let (fresh, left_out) = deduplicated(&[waiting(1, text, 0), ok.clone()], "", &[]);
        assert_eq!(fresh, [ok]);
        assert_eq!(left_out, [(format!("{:016x}", 1), LIVE)]);
    }
}
