//! Making room in the development skill (#3682). The model only drafts text. The boss
//! checks the rewrite, measures it and opens it through the ordinary lessons flow.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use super::proposals::{
    BRANCH, WEEK, file_at, lesson_line, lesson_said, over_margin, plural, size_warning, spanned,
};
use super::takeover::OpenedBy;
use super::{
    Cited, Following, Github, Lesson, LessonsPull, Skill, Store, ask, clean, git, git_output, line,
    merge, scope,
};
use crate::boundary::{guard, wrap};
use crate::evidence::sha256_hex;
use crate::github::Repo;
use crate::outbound::code_span;
use crate::repository_skills::lf_bytes;
use crate::skills::MAX_SKILL_BYTES;
use crate::tracker::Api;
use crate::{Executor, Profile};

/// How long after its creation a compaction this boss didn't check holds back fitting.
const FOREIGN_HOLD_SECS: u64 = 24 * 60 * 60;

pub(super) const REVIEW: &str = "review it on GitHub, or decline it here";

/// How long the boss waits after a first failed attempt, and at least between two looks for a
/// changed skill while it waits.
const HOUR: u64 = 60 * 60;
/// The longest it waits between attempts.
const LONGEST_WAIT: u64 = 24 * HOUR;

/// Why the boss only watches a compaction instead of following it to its merge (#4460).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unfollowed {
    /// Its branch carries another boss's digest.
    OtherBoss,
    /// This boss has pushed no compaction to compare it with.
    NothingToCompare,
    /// Its branch is this boss's, but its head isn't the commit the boss pushed.
    HeadMoved,
    /// Its branch carries this boss's digest, which anyone who compacts or reads the same skill
    /// can produce, but the boss has no record of pushing it.
    CommitUnknown,
    /// Its branch is this boss's, but shares no history with the linked branch.
    Unrelated,
}

impl Unfollowed {
    pub(super) fn words(self) -> String {
        let why = match self {
            Self::OtherBoss => {
                "Another boss's compaction: its branch isn't the one this boss last pushed"
            }
            Self::NothingToCompare => "This boss has no compaction of its own to compare this with",
            Self::HeadMoved => {
                "The branch is this boss's, but its head isn't the commit the boss pushed"
            }
            Self::CommitUnknown => {
                "Another boss's compaction, or the boss can't tell whose: it has no record of \
                 pushing this branch"
            }
            Self::Unrelated => {
                "The branch is this boss's, but it shares no history with the linked branch"
            }
        };
        format!("{why}: {REVIEW}")
    }
}

impl LessonsPull {
    pub(super) fn foreign_compaction(&self) -> bool {
        self.compaction && self.commit.is_empty()
    }

    /// Whether new lessons wait for this compaction instead of being fitted to the skill.
    pub(super) fn holds_fitting(&self, now: u64) -> bool {
        self.compaction
            && (!self.foreign_compaction()
                || self.following.merged
                || now.saturating_sub(self.at_unix) < FOREIGN_HOLD_SECS)
    }

    /// What the row of a foreign compaction says at `now`, not followed because of `why`: none
    /// when the boss has yet to look at a branch of its own.
    pub(super) fn foreign_notice(&self, why: Option<Unfollowed>, now: u64) -> String {
        if self.following.merged {
            return "A compaction from another boss, or one this boss lost track of, merged: new \
                    lessons wait until the boss checks the merge"
                .into();
        }
        let lessons = if self.holds_fitting(now) {
            "New lessons wait until it is merged, closed or declined, for at most 24 hours from \
             its creation"
        } else {
            "It was created over 24 hours ago: new lessons are fitted while space remains in the \
             skill"
        };
        let why = match (&self.following.not_taken, why) {
            (Some(not_taken), _) => not_taken.clone(),
            (None, Some(why)) => why.words(),
            (None, None) => {
                format!("The branch is this boss's, but its head isn't checked yet: {REVIEW}")
            }
        };
        format!("{why}. {lessons}")
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct State {
    /// A gathering can see a full skill even when none of its lessons fit.
    pending: bool,
    /// Don't immediately recompact a partial saving.
    seen: String,
    /// After a decline, a fresh size refusal and the end of the wait are both required.
    declined_at: Option<u64>,
    /// The digest of the skill this boss last pushed a compaction of: its branch carries it.
    /// Before #4460 it was also the scheduling [`hint`](Self::hint).
    local: Option<String>,
    /// The digest of the full skill in the clone when the boss last tried to draft, empty for
    /// none: the same one isn't due again.
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
    /// The boss's last commit on a compaction's branch (#4460). It outlives the pull request's
    /// record, which a lost create reply or a close drops.
    #[serde(skip_serializing_if = "Option::is_none")]
    pushed: Option<Pushed>,
    /// Kept across a lost create reply, until the pull request is recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    opening: Option<Opening>,
    pub(super) retry_at: u64,
    /// The attempts since the last compaction that succeeded, all on one version of the skill;
    /// `retry_at` is when the next may start (#4732).
    #[serde(skip_serializing_if = "Option::is_none")]
    tried: Option<Tried>,
    /// Propose even a small queue once the fetched branch contains this merge.
    pub(super) flush_after: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Tried {
    /// The digest of the skill they were for, as the linked branch had it.
    skill: String,
    /// How many failed in a row. One a crash cut short waits its turn but isn't counted.
    failures: u32,
    /// Why the last one failed.
    why: String,
    /// When the boss last looked whether the linked branch still has that skill.
    looked: u64,
}

/// The attempts to make room in the development skill that failed in a row (#4732).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompactionFailures {
    /// How many: at least 1.
    pub failed: u32,
    /// Why the last one failed, redacted.
    pub why: String,
    /// The boss tries again from then on (Unix seconds), or sooner once the skill changes on
    /// the linked branch.
    pub next_unix: u64,
}

/// How long the boss waits once `failures` attempts in a row failed: 1, 2, 4, 8 and 16 hours,
/// then a day.
fn retry_wait(failures: u32) -> u64 {
    (HOUR << failures.saturating_sub(1).min(5)).min(LONGEST_WAIT)
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pushed {
    branch: String,
    commit: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Opening {
    branch: String,
    file: String,
    /// The checked rewrite's mode and blob, as [`skill_entry`] gives them.
    rewrite: String,
    warning: String,
    /// The branch's newest pull request before this attempt, or 0: this attempt's is newer.
    #[serde(default)]
    after: u64,
}

fn digest(text: &str) -> String {
    sha256_hex(text.replace("\r\n", "\n").as_bytes())
}

pub(super) fn candidate(text: &str) -> bool {
    over_margin(lf_bytes(text.as_bytes()))
        && merge::split(text).1.iter().any(|line| scope::bullet(line))
}

impl State {
    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether a compaction may make room in skill `text`: not when it has no lessons, or the
    /// last one left it so.
    pub(super) fn can_compact(&self, text: &str) -> bool {
        candidate(text) && (self.declined_at.is_some() || self.seen != digest(text))
    }

    pub(super) fn observe(&mut self, text: &str) {
        if self.declined_at.is_none() {
            self.pending = candidate(text) && self.seen != digest(text);
        }
    }

    pub(super) fn declined(&mut self, closed: u64) {
        self.declined_at = Some(closed);
        self.pending = false;
        self.tried = None;
    }

    pub(super) fn wait_notice(closed: u64) -> String {
        format!(
            ". The last compaction was declined; the next needs a new lesson that won't fit \
             and can be offered no earlier than {} UTC (7 days after closing)",
            crate::runs::utc(closed.saturating_add(WEEK))
        )
    }

    pub(super) fn size_refused(&mut self, now: u64, warning: &mut String) {
        if let Some(closed) = self.declined_at {
            self.pending = true;
            if now < closed.saturating_add(WEEK) {
                warning.push_str(&Self::wait_notice(closed));
            }
        }
    }

    pub(super) fn waiting(&self, now: u64) -> bool {
        self.declined_at
            .is_some_and(|closed| !self.pending || now < closed.saturating_add(WEEK))
    }

    pub(super) fn finished(&mut self, text: &str, flush_after: Option<&str>) {
        self.seen = digest(text);
        self.opening = None;
        self.declined_at = None;
        self.pending = false;
        self.retry_at = 0;
        self.tried = None;
        self.flush_after = flush_after.map(str::to_owned);
    }

    /// Starts an attempt on skill `text` at `now`. It waits as if it had failed already, so one
    /// that a crash cuts short isn't tried again at once.
    fn attempt(&mut self, text: &str, now: u64) {
        let skill = digest(text);
        let same = self.tried.take().filter(|tried| tried.skill == skill);
        let tried = Tried {
            skill,
            looked: now,
            ..same.unwrap_or_default()
        };
        self.retry_at = now.saturating_add(retry_wait(tried.failures.saturating_add(1)));
        self.tried = Some(tried);
    }

    /// Counts the attempt that [`attempt`](Self::attempt) started as failed, because of `why`.
    pub(super) fn attempt_failed(&mut self, why: String) {
        if let Some(tried) = &mut self.tried {
            tried.failures = tried.failures.saturating_add(1);
            tried.why = why;
        }
    }

    /// Whether the boss has an attempt to compare the linked branch's skill with.
    pub(super) fn has_tried(&self) -> bool {
        self.tried.is_some()
    }

    /// Whether it is time to look if the linked branch still has the skill the attempts were
    /// for: once an hour, however long the wait for the next attempt.
    pub(super) fn look_due(&self, now: u64) -> bool {
        self.tried
            .as_ref()
            .is_some_and(|tried| now >= tried.looked.saturating_add(HOUR))
    }

    /// The linked branch has skill `text` at `now`: another one than the attempts were for
    /// starts again from no failures, without a wait.
    pub(super) fn look(&mut self, text: &str, now: u64) {
        let Some(tried) = &mut self.tried else {
            return;
        };
        if tried.skill == digest(text) {
            tried.looked = now;
        } else {
            self.tried = None;
            // Not 0: it names the next attempt's branch.
            self.retry_at = self.retry_at.min(now);
        }
    }

    /// The attempts that failed in a row, if any did.
    pub(super) fn failures(&self) -> Option<CompactionFailures> {
        let tried = self.tried.as_ref().filter(|tried| tried.failures > 0)?;
        Some(CompactionFailures {
            failed: tried.failures,
            why: tried.why.clone(),
            next_unix: self.retry_at,
        })
    }

    /// Whether a compaction may be open on GitHub without its pull request recorded.
    pub(super) fn is_opening(&self) -> bool {
        self.opening.is_some()
    }

    /// Leaves off a compaction whose pull request GitHub doesn't show. It stays due.
    pub(super) fn forget_opening(&mut self) {
        self.opening = None;
    }

    /// Whether `pull` is this boss's, as far as it knows without asking GitHub: a compaction
    /// recorded without its commit is only while its branch has the name this boss gives its own.
    pub(super) fn owns(&self, pull: &LessonsPull) -> bool {
        !pull.foreign_compaction()
            || matches!(
                self.not_own(&pull.branch),
                None | Some(Unfollowed::CommitUnknown)
            )
    }

    pub(super) fn due(&self, repo: &Repo, now: u64) -> bool {
        (self.pending && !self.waiting(now))
            || (self.declined_at.is_none()
                && local_candidate(repo)
                    .is_some_and(|hash| hash != self.seen && self.hinted() != Some(&hash)))
    }

    fn hinted(&self) -> Option<&String> {
        let hint = self.hint.as_ref().or(self.local.as_ref());
        hint.filter(|hash| !hash.is_empty())
    }

    /// Two bosses drafting the same skill race for the same new-branch lease, not
    /// separate timestamped branches. A decline or failed attempt allows a new name.
    pub(super) fn branch(&self, text: &str) -> String {
        let attempt = self.retry_at.max(self.declined_at.unwrap_or_default());
        format!("{BRANCH}compact-{}-{attempt}", &digest(text)[..16])
    }

    /// Whether `branch` carries the digest of this boss's last compaction, as
    /// [`branch`](Self::branch) names it; None when it has pushed none. The digest names the
    /// skill, not the boss: it never shows that the branch is this boss's.
    fn own_digest(&self, branch: &str) -> Option<bool> {
        let own = self.local.as_deref()?.get(..16)?;
        let named = branch
            .strip_prefix(BRANCH)
            .and_then(|rest| rest.strip_prefix("compact-"))
            .and_then(|rest| rest.split_once('-'));
        Some(named.is_some_and(|(hash, attempt)| hash == own && !attempt.is_empty()))
    }

    /// Why compaction branch `branch` doesn't count as this boss's: None only when the boss
    /// recorded that it pushed it.
    pub(super) fn not_own(&self, branch: &str) -> Option<Unfollowed> {
        match self.own_digest(branch) {
            None => Some(Unfollowed::NothingToCompare),
            Some(false) => Some(Unfollowed::OtherBoss),
            Some(true) => self
                .pushed
                .as_ref()
                .is_none_or(|pushed| pushed.branch != branch)
                .then_some(Unfollowed::CommitUnknown),
        }
    }

    /// Why this boss doesn't follow foreign compaction `pull`, as far as it knows without
    /// asking GitHub: None when it has yet to look at a branch of its own.
    pub(super) fn unfollowed(&self, pull: &LessonsPull) -> Option<Unfollowed> {
        self.not_own(&pull.branch).or_else(|| {
            pull.following
                .unfollowed
                .filter(|why| matches!(why, Unfollowed::HeadMoved | Unfollowed::Unrelated))
        })
    }

    /// The boss's last commit on compaction branch `branch` is `commit`.
    pub(super) fn pushed(&mut self, branch: &str, commit: &str) {
        self.pushed = Some(Pushed {
            branch: branch.to_owned(),
            commit: commit.to_owned(),
        });
    }

    pub(super) fn remember_opening(
        &mut self,
        branch: &str,
        commit: &str,
        skill: &Skill,
        rewrite: String,
        warning: &str,
        after: u64,
    ) {
        // Fetching doesn't update the reading copy. Record the input used to name the branch.
        self.local = Some(digest(&skill.text));
        self.hint = self.local.clone();
        self.pushed(branch, commit);
        self.opening = Some(Opening {
            branch: branch.to_owned(),
            file: skill.file.clone(),
            rewrite,
            warning: warning.to_owned(),
            after,
        });
    }

    fn opening_for(&self, branch: &str, file: &str) -> Option<&Opening> {
        self.opening
            .as_ref()
            .filter(|opening| self.own_digest(branch) == Some(true) && opening.file == file)
    }
}

/// The skill's mode and blob at `head`, to compare the committed file without decoding an
/// arbitrary head as lossy UTF-8.
pub(super) async fn skill_entry(repo: &Repo, head: &str, file: &str) -> Result<Option<String>> {
    let entry = git(&repo.path, &["ls-tree", "-z", head, "--", file]).await?;
    let Some((metadata, path)) = entry.split_once('\t') else {
        return Ok(None);
    };
    if path.strip_suffix('\0') != Some(file) {
        return Ok(None);
    }
    let file = metadata.starts_with("100644 blob ") || metadata.starts_with("100755 blob ");
    Ok(file.then(|| metadata.to_owned()))
}

/// The commit `head` forked from `base` at, if `head` still holds the checked rewrite and that
/// commit the skill it was made from. A rebase can move the fork without changing either.
async fn checked_base(
    repo: &Repo,
    head: &str,
    base: &str,
    opening: &Opening,
    input: Option<&str>,
) -> Result<Option<String>> {
    if skill_entry(repo, head, &opening.file).await?.as_ref() != Some(&opening.rewrite) {
        return Ok(None);
    }
    let Some(fork) = merge::common_ancestor(repo, head, base).await? else {
        return Ok(None);
    };
    let before = file_at(&repo.path, &fork, &opening.file).await?;
    Ok((input == Some(digest(&before).as_str())).then_some(fork))
}

const INCOMPLETE: &str = "GitHub didn't list the compaction's pull requests completely";

/// The pull requests opened from `branch`, in any state, newest first.
async fn pulls_from(api: &dyn Api, repo: &Repo, branch: &str) -> Result<Vec<Value>> {
    let (owner, name) = repo.slug.split_once('/').context("expected owner/name")?;
    let data = crate::pulls::reviews::confirmed(
        api.graphql(
            "query LostCompaction($owner: String!, $name: String!, $branch: String!) {
                repository(owner: $owner, name: $name) {
                    pullRequests(headRefName: $branch, first: 100,
                                 orderBy: {field: CREATED_AT, direction: DESC}) {
                        nodes { number state baseRefName isCrossRepository createdAt }
                    }
                }
            }",
            json!({"owner": owner, "name": name, "branch": branch}),
        )
        .await?,
    )?;
    let pulls = &data["repository"]["pullRequests"]["nodes"];
    Ok(pulls.as_array().context(INCOMPLETE)?.clone())
}

/// The number of the newest pull request opened from `branch`, or 0. An earlier attempt can
/// have used the same branch name.
pub(super) async fn newest_from(api: &dyn Api, repo: &Repo, branch: &str) -> Result<u64> {
    let mut newest = 0;
    for pr in pulls_from(api, repo, branch).await? {
        newest = newest.max(pr["number"].as_u64().context(INCOMPLETE)?);
    }
    Ok(newest)
}

/// The pull request that the attempt `opening` opened, and when it was created, if it closed or
/// merged before the boss recorded it.
async fn ended(api: &dyn Api, repo: &Repo, opening: &Opening) -> Result<Option<(u64, u64)>> {
    let missing = INCOMPLETE;
    let mut newest = None;
    for pr in pulls_from(api, repo, &opening.branch).await? {
        if pr["isCrossRepository"].as_bool().context(missing)?
            || pr["baseRefName"].as_str().context(missing)? != repo.branch
        {
            continue;
        }
        let number = pr["number"].as_u64().context(missing)?;
        // An earlier attempt's says nothing of this one, even reopened.
        if number <= opening.after {
            continue;
        }
        if pr["state"].as_str().context(missing)? == "OPEN" {
            return Ok(None);
        }
        if newest.is_none() {
            newest = Some((
                number,
                crate::pulls::pull_time(&pr["createdAt"])?.context(missing)?,
            ));
        }
    }
    Ok(newest)
}

/// A clone can already be full before the first gathering. This is only a scheduling
/// hint: draft always uses the development skill at the fetched base.
fn local_candidate(repo: &Repo) -> Option<String> {
    let files = crate::repository_skills::skill_files(&repo.path).ok()?;
    files.iter().find_map(|path| {
        let meta = std::fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAX_SKILL_BYTES * 2 || !over_margin(meta.len()) {
            return None;
        }
        let text = std::fs::read_to_string(path).ok()?;
        let name = crate::skills::front_matter_name(text.trim_start_matches('\u{feff}'))
            .unwrap_or_else(|| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
        ((files.len() == 1 || super::development_name(&name)) && candidate(&text))
            .then(|| digest(&text))
    })
}

/// A compaction open on GitHub into the linked branch.
pub(super) struct OpenCompaction {
    pub(super) number: u64,
    pub(super) branch: String,
    /// When it was created.
    pub(super) at_unix: u64,
}

/// The compactions open on GitHub into the linked branch, whoever opened them.
pub(super) async fn open_compactions(api: &dyn Api, repo: &Repo) -> Result<Vec<OpenCompaction>> {
    let (owner, name) = repo.slug.split_once('/').context("expected owner/name")?;
    let prefix = format!("{BRANCH}compact-");
    let mut open = Vec::new();
    let mut after = None;
    loop {
        let data = crate::pulls::reviews::confirmed(
            api.graphql(
                "query OpenCompactions($owner: String!, $name: String!, $after: String) {
                    repository(owner: $owner, name: $name) {
                        pullRequests(states: OPEN, first: 100, after: $after) {
                            nodes { number headRefName baseRefName isCrossRepository createdAt }
                            pageInfo { hasNextPage endCursor }
                        }
                    }
                }",
                json!({"owner": owner, "name": name, "after": after}),
            )
            .await?,
        )?;
        let pulls = &data["repository"]["pullRequests"];
        let missing = "GitHub didn't list open pull requests completely";
        for pr in pulls["nodes"].as_array().context(missing)? {
            let branch = pr["headRefName"].as_str().context(missing)?;
            if !branch.starts_with(&prefix)
                || pr["isCrossRepository"].as_bool().context(missing)?
                || pr["baseRefName"].as_str().context(missing)? != repo.branch
            {
                continue;
            }
            open.push(OpenCompaction {
                number: pr["number"].as_u64().context(missing)?,
                branch: branch.to_owned(),
                at_unix: crate::pulls::pull_time(&pr["createdAt"])?.context(missing)?,
            });
        }
        let page = &pulls["pageInfo"];
        if !page["hasNextPage"].as_bool().context(missing)? {
            return Ok(open);
        }
        let cursor = page["endCursor"].as_str().context(missing)?;
        ensure!(
            !cursor.is_empty() && after.as_deref() != Some(cursor),
            "{missing}"
        );
        after = Some(cursor.to_owned());
    }
}

/// Recover a lost create reply only for the rewrite we checked. Otherwise just watch
/// the open pull request, which may have been reopened or proposed by another boss. A lost one
/// that already closed or merged is recorded too: the next look settles it.
pub(super) async fn existing(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    skill: &Skill,
    base: &str,
) -> Result<Option<String>> {
    let api = github.api();
    let state = Store::read(&profile.dir, repo)?.compaction;
    let mut found = None;
    let mut best = None;
    for open in open_compactions(api, repo).await? {
        let OpenCompaction {
            number,
            branch,
            at_unix,
        } = open;
        // One numbered before this attempt is an earlier one, reopened.
        let opening = state
            .opening_for(&branch, &skill.file)
            .filter(|opening| number > opening.after);
        let checked = if let Some(opening) = opening {
            let head = github.fetch_branch(repo, &branch).await?;
            checked_base(repo, &head, base, opening, state.local.as_deref())
                .await?
                .map(|fork| (head, fork))
        } else {
            None
        };
        let own = checked.is_none() && pushed_commit(repo, &state, &branch).await?.is_some();
        // Another pull can hold the same rewrite. Prefer the branch we recorded, then the
        // first checked one, then the first on a branch of ours, then the first foreign one.
        let (rank, last) = match &state.opening {
            Some(opening) if checked.is_some() && opening.branch == branch => (3, true),
            Some(_) if checked.is_some() => (2, false),
            opening if own => (1, opening.is_none()),
            _ => (0, false),
        };
        if Some(rank) > best {
            best = Some(rank);
            found = Some((number, branch, at_unix, checked));
        }
        if last {
            break;
        }
    }
    let mut file = &skill.file;
    let mut over = false;
    if let Some(opening) = &state.opening
        && found.as_ref().is_none_or(|(.., checked)| checked.is_none())
        && let Some((number, at_unix)) = ended(api, repo, opening).await?
    {
        found = Some((number, opening.branch.clone(), at_unix, None));
        file = &opening.file;
        over = true;
    }
    let Some((number, branch, at_unix, checked)) = found else {
        return Ok(None);
    };
    let url = format!("https://{}/{}/pull/{number}", repo.host, repo.slug);
    let (notice, unchecked) = Store::update(&profile.dir, repo, |store| {
        if let Some(open) = &store.pull {
            let notice = format!("Already following lessons pull request {}", open.url);
            return Ok((notice, None));
        }
        ensure!(
            store.compaction.opening == state.opening && store.compaction.local == state.local,
            "the compaction changed while checking open pull requests"
        );
        let mut pull = LessonsPull {
            number,
            url: url.clone(),
            branch,
            file: file.clone(),
            base: base.to_owned(),
            labels: Vec::new(),
            at_unix,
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
        let notice = if let (Some(opening), Some((head, fork))) = (&state.opening, checked) {
            pull.base = fork;
            pull.size_warning = opening.warning.clone();
            store.compaction.pushed(&pull.branch, &head);
            pull.commit = head;
            store.compaction.finished(&skill.text, None);
            format!("Recovered lessons compaction {url} for its owner to approve")
        } else {
            pull.following.waiting = None;
            store.compaction.retry_at = 0;
            store.compaction.opening = None;
            if over {
                format!("Lessons compaction {url} ended before the boss recorded it")
            } else {
                format!("Lessons compaction {url}")
            }
        };
        let unchecked = (pull.foreign_compaction() && !over).then(|| pull.clone());
        store.pull = Some(pull);
        anyhow::Ok((notice, unchecked))
    })??;
    let Some(pull) = unchecked else {
        return Ok(Some(notice));
    };
    // It is recorded: a failure here must not hide it, and the next look tries again.
    Ok(Some(match match_back(github, profile, repo, &pull).await {
        Ok(Matched::Followed(notice)) => notice,
        Ok(Matched::Not(why)) => format!("{notice}: {}", why.words()),
        Err(error) => format!(
            "{notice}: the boss couldn't check whether it is its own: {}",
            line(&format!("{error:#}"))
        ),
    }))
}

/// What became of a compaction recorded without its commit.
pub(super) enum Matched {
    /// The boss follows it to its merge again: what to say of it.
    Followed(String),
    Not(Unfollowed),
}

/// The commit this boss last pushed to compaction branch `branch`, from what it holds itself:
/// its record, or its clone's own push. A fetch moves the clone's branch to whatever head
/// GitHub has, so only the reflog entry that `git push` writes counts. None when it has neither,
/// or the branch carries another digest.
async fn pushed_commit(repo: &Repo, state: &State, branch: &str) -> Result<Option<String>> {
    if state.own_digest(branch) != Some(true) {
        return Ok(None);
    }
    if let Some(pushed) = state.pushed.as_ref().filter(|p| p.branch == branch) {
        return Ok(Some(pushed.commit.clone()));
    }
    let tracking = format!("refs/remotes/origin/{branch}");
    let args = ["reflog", "show", "--format=%H%x09%gs", &tracking, "--"];
    let out = git_output(&repo.path, &args).await?;
    if !out.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|entry| entry.split_once('\t'))
        .find(|(_, what)| *what == "update by push")
        .map(|(commit, _)| commit.to_owned()))
}

/// The boss's compaction state, once it holds the boss's push of `branch` if only the clone
/// recorded that.
pub(super) async fn state_for(profile: &Profile, repo: &Repo, branch: &str) -> Result<State> {
    let state = Store::read(&profile.dir, repo)?.compaction;
    if state.not_own(branch) != Some(Unfollowed::CommitUnknown) {
        return Ok(state);
    }
    let Some(commit) = pushed_commit(repo, &state, branch).await? else {
        return Ok(state);
    };
    Store::update(&profile.dir, repo, |store| {
        if store.compaction == state {
            store.compaction.pushed(branch, &commit);
        }
    })?;
    Ok(Store::read(&profile.dir, repo)?.compaction)
}

/// Follows `pull`, an open compaction recorded without its commit, to its merge again if it is
/// this boss's own: the boss recorded that it pushed its branch, and its head is the commit it
/// pushed. Otherwise saves why not.
pub(super) async fn match_back(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
) -> Result<Matched> {
    let state = state_for(profile, repo, &pull.branch).await?;
    let why = if let Some(why) = state.not_own(&pull.branch) {
        why
    } else {
        let head = github.fetch_branch(repo, &pull.branch).await?;
        if state.pushed.as_ref().is_none_or(|p| p.commit != head) {
            Unfollowed::HeadMoved
        } else {
            let whose = Whose::Pushed;
            match follow_at(github, profile, repo, pull, &state, &head, whose).await? {
                At::Followed => {
                    return Ok(Matched::Followed(format!(
                        "Lessons compaction {} is this boss's own, at the commit it pushed: the \
                         boss follows it again, for its owner to approve",
                        pull.url
                    )));
                }
                At::Unrelated => Unfollowed::Unrelated,
                At::Refused(why) => bail!("{why}"),
            }
        }
    };
    let words = why.words();
    if pull.following.unfollowed != Some(why) || pull.following.waiting.as_ref() != Some(&words) {
        Store::update(&profile.dir, repo, |store| {
            let open = store.pull.as_mut();
            if let Some(open) =
                open.filter(|open| open.number == pull.number && open.foreign_compaction())
            {
                open.following.unfollowed = Some(why);
                open.following.waiting = Some(words);
            }
        })?;
    }
    Ok(Matched::Not(why))
}

/// Why the boss may follow a compaction at a commit.
pub(super) enum Whose {
    /// It is the commit this boss pushed.
    Pushed,
    /// Its owner asked for it.
    Asked,
    /// Its owner's own peer says that it opened it (#4732).
    Peer(OpenedBy),
}

/// What became of following a compaction at a commit.
pub(super) enum At {
    Followed,
    /// It shares no history with the linked branch.
    Unrelated,
    /// Its change isn't one the boss could have drafted: why.
    Refused(String),
}

/// Records `head` as the boss's commit on compaction `pull`, so that its repairs, its owner's
/// approval and its merge apply to it. `state` is what its branch was checked against: it must
/// still be the store's, as must the takeover that `pull` names, with lessons on. Unless this
/// boss pushed it (`whose`), the head may be anyone's: it must be a change the boss could have
/// drafted ([`check_rewrite`]).
pub(super) async fn follow_at(
    github: &dyn Github,
    profile: &Profile,
    repo: &Repo,
    pull: &LessonsPull,
    state: &State,
    head: &str,
    whose: Whose,
) -> Result<At> {
    let base = github.fetch(repo).await?;
    let Some(fork) = merge::common_ancestor(repo, head, &base).await? else {
        return Ok(At::Unrelated);
    };
    let before = file_at(&repo.path, &fork, &pull.file).await?;
    let after = file_at(&repo.path, head, &pull.file).await?;
    if !matches!(whose, Whose::Pushed) {
        let changed = merge::changed_files(repo, &fork, head).await?;
        if let Err(why) = check_rewrite(&pull.file, &changed, &before, &after) {
            return Ok(At::Refused(format!("{why:#}")));
        }
    }
    Store::update(&profile.dir, repo, |store| {
        let open = store.pull.as_mut();
        let Some(open) = open
            .filter(|open| {
                open.number == pull.number
                    && open.compaction
                    && open.commit == pull.commit
                    // Lessons turned off and on meanwhile end what its peer left to the boss.
                    && open.opened_by == pull.opened_by
            })
            .filter(|_| !store.off && store.compaction == *state)
        else {
            bail!("the compaction changed while the boss checked it: retrying later");
        };
        open.commit = head.to_owned();
        open.base = fork;
        open.size_warning = size_warning(&before, &after);
        open.following = Following {
            held: open.following.held.take(),
            ..Following::opened()
        };
        open.on_ask = matches!(whose, Whose::Asked);
        open.opened_by = match whose {
            Whose::Peer(peer) => Some(peer),
            Whose::Pushed | Whose::Asked => None,
        };
        open.left_to = None;
        let own = open.opened_by.is_none();
        // An earlier decline still delays the next compaction, unless this one merges.
        if store.compaction.declined_at.is_none() {
            let flush_after = store.compaction.flush_after.take();
            store.compaction.finished(&before, flush_after.as_deref());
        }
        // A peer's stays the peer's: the boss must not take it for its own once given back.
        if own {
            store.compaction.pushed(&pull.branch, head);
        }
        Ok(At::Followed)
    })?
}

/// The id [`rewritten`] gives the lesson of line `line`: it names that exact line.
pub(super) fn line_id(line: &str) -> String {
    digest(line)[..16].to_owned()
}

/// The lines compacted skill `after` has in its Lessons section that `before` hasn't, as
/// lessons with the evidence each cites: a repair round may reword or drop only those.
pub(super) fn rewritten(before: &str, after: &str) -> Vec<Lesson> {
    scope::minus(&merge::split(after).1, &merge::split(before).1)
        .into_iter()
        .filter(|line| scope::bullet(line))
        .filter_map(|line| {
            let evidence = evidence(line)?
                .split(", ")
                .map(cited_piece)
                .collect::<Option<Vec<_>>>()?;
            Some(Lesson {
                id: line_id(line),
                text: lesson_said(line).to_owned(),
                evidence,
                run: String::new(),
                at_unix: 0,
                review_trusted: None,
            })
        })
        .collect()
}

/// A piece of a lesson line's evidence: `#12 ci-1 abcdef123456`, or without its commit.
fn cited_piece(piece: &str) -> Option<Cited> {
    let (number, round) = piece.trim().strip_prefix('#')?.split_once(' ')?;
    let (round, commit) = round
        .rsplit_once(' ')
        .filter(|(_, last)| last.len() >= 7 && last.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or((round, ""));
    Some(Cited {
        pull_request: number.parse().ok()?,
        round: round.to_owned(),
        commit: commit.to_owned(),
    })
}

/// Whether `commit`, the merge of a pull [`existing`] found, compacted `file`: it changed
/// only that file's Lessons section and made it smaller. The branch's name proves nothing.
pub(super) async fn landed(repo: &Repo, commit: &str, file: &str) -> Result<bool> {
    let parent = format!("{commit}^");
    let Ok(parent) = git(&repo.path, &["rev-parse", "--verify", &parent]).await else {
        return Ok(false);
    };
    let parent = parent.trim();
    if merge::changed_files(repo, parent, commit).await? != [file] {
        return Ok(false);
    }
    let before = file_at(&repo.path, parent, file).await?;
    let after = file_at(&repo.path, commit, file).await?;
    Ok(merge::split(&before).0 == merge::split(&after).0
        && lf_bytes(after.as_bytes()) < lf_bytes(before.as_bytes()))
}

#[derive(Deserialize)]
struct DropLesson {
    lesson: usize,
    why: String,
}

#[derive(Deserialize)]
struct Combine {
    lessons: Vec<usize>,
    text: String,
    why: String,
}

#[derive(Deserialize)]
struct Shorten {
    lesson: usize,
    text: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Rewrite {
    #[serde(deserialize_with = "readable")]
    merged: Vec<Combine>,
    #[serde(deserialize_with = "readable")]
    dropped: Vec<DropLesson>,
    #[serde(deserialize_with = "readable")]
    shortened: Vec<Shorten>,
}

/// The edits of a list that have the form asked for: none of one that isn't a list, as when the
/// model says null for no edits. The boss can't match any other to its lesson, which keeps its
/// line.
fn readable<'de, D: Deserializer<'de>, T: DeserializeOwned>(from: D) -> Result<Vec<T>, D::Error> {
    let Value::Array(edits) = Value::deserialize(from)? else {
        return Ok(Vec::new());
    };
    Ok(edits
        .into_iter()
        .filter_map(|edit| serde_json::from_value(edit).ok())
        .collect())
}

#[derive(Debug)]
pub(super) struct Draft {
    pub(super) skill: String,
    pub(super) warning: String,
    pub(super) body: String,
}

/// Drafts a compaction of `skill`, as `base` has it. `attempted` becomes true once this counts
/// as an attempt, just before the model is asked: an error from then on is a failed one. None
/// when there is nothing to compact, or this agent's boss does it by now.
pub(super) async fn draft(
    executor: Option<&dyn Executor>,
    profile: &Profile,
    repo: &Repo,
    base: &str,
    skill: &Skill,
    now: u64,
    attempted: &mut bool,
) -> Result<Option<Draft>> {
    let local = local_candidate(repo);
    let state = Store::read(&profile.dir, repo)?.compaction;
    if !state.can_compact(&skill.text) {
        if state.pending || state.hinted() != local.as_ref() || state.opening.is_some() {
            Store::update(&profile.dir, repo, |store| {
                store.compaction.pending = false;
                store.compaction.hint = Some(local.unwrap_or_default());
                store.compaction.opening = None;
            })?;
        }
        return Ok(None);
    }
    // Reserve before asking: a malformed answer or a timeout can't trigger a model call
    // after every plan. Don't give the model tools or access to the checkout.
    let reserved = Store::update(&profile.dir, repo, |store| {
        if store.off
            || store.pull.is_some()
            || store.compaction.waiting(now)
            || now < store.compaction.retry_at
        {
            return false;
        }
        store.compaction.attempt(&skill.text, now);
        store.compaction.pending = true;
        store.compaction.hint = Some(local.unwrap_or_default());
        store.compaction.opening = None;
        true
    })?;
    ensure!(
        reserved,
        "waiting to retry the development skill compaction"
    );
    *attempted = true;
    let provider = crate::plan_draft::provider_for(profile, None)?;
    let files = git(&repo.path, &["ls-tree", "-r", "-z", "--name-only", base]).await?;
    let prompt = prompt(&skill.text, &files);
    let (answer, _) = ask(executor, profile, provider, &prompt).await?;
    let mut compacting = Compacting::new(skill)?;
    let failed = compacting.apply(written(&answer)?, None);
    let mut unanswered = None;
    if !failed.is_empty() {
        // Its boss may have connected, or begun to tend it, during the first call (#4732).
        if super::left_to_boss(profile, repo) {
            return Ok(None);
        }
        // The owner may have switched lessons off during the first call.
        let store = Store::read(&profile.dir, repo)?;
        if !store.off && store.pull.is_none() {
            let prompt = compacting.retry_prompt(&failed);
            // Without a usable second answer, only the lines that failed are lost.
            match ask(executor, profile, provider, &prompt)
                .await
                .and_then(|(answer, _)| written(&answer))
            {
                Ok(again) => {
                    compacting.apply(again, Some(&failed));
                }
                Err(error) => unanswered = Some(format!("{error:#}")),
            }
        }
    }
    Ok(Some(compacting.finish(&failed, unanswered)?))
}

fn written(answer: &str) -> Result<Rewrite> {
    serde_json::from_str(&crate::team::written_plan(answer))
        .map_err(|_| anyhow!("the boss's model didn't return a complete compaction"))
}

fn prompt(text: &str, files: &str) -> String {
    // Give evidence about obsolete paths without sending the whole repository tree.
    let mentioned = files
        .split_terminator('\0')
        .filter(|file| !file.is_empty() && text.contains(file))
        .collect::<Vec<_>>()
        .join("\n");
    let numbered = merge::split(text)
        .1
        .into_iter()
        .filter(|line| scope::bullet(line))
        .enumerate()
        .map(|(i, line)| format!("[{}] {}", i + 1, clean(line, usize::MAX)))
        .collect::<Vec<_>>()
        .join("\n");
    let save = lf_bytes(text.as_bytes()).saturating_sub(MAX_SKILL_BYTES * 4 / 5);
    guard(&format!(
        "Compact only the Lessons section of this development skill. Merge lessons that say \
         the same thing, shorten wordy ones and drop only lessons about code that no longer \
         exists. Use the list of tracked paths mentioned verbatim in the skill; a partial \
         path isn't proof that code is gone. Keep guidance that is still true or uncertain, \
         even if you can't get under 80% of {MAX_SKILL_BYTES} UTF-8 bytes counting CRLF as LF. \
         Aim to save at least {save} bytes. Add no lesson. {} \
         Don't run commands or change files.\n\n\
         Return only edits as JSON: {{\"merged\":[{{\"lessons\":[1,2],\"text\":\"...\",\
         \"why\":\"...\"}}],\"dropped\":[{{\"lesson\":3,\"why\":\"...\"}}],\
         \"shortened\":[{{\"lesson\":4,\"text\":\"...\"}}]}}. Use each original [n] number \
         at most once. Explain why each group belongs together and each drop is obsolete. \
         Give replacement text WITHOUT bullet or evidence: the boss supplies both, combining \
         citations for merges. Omit unchanged lessons. Use empty lists if none.\n\n{}\n\n{}",
        scope::line_rules(),
        wrap(
            "tracked paths mentioned in the skill",
            &crate::redact::redact(&mentioned).0
        ),
        wrap("development skill lessons", &numbered),
    ))
}

fn evidence(line: &str) -> Option<&str> {
    line.strip_suffix(')')?
        .rsplit_once(" (evidence: ")
        .map(|(_, e)| e)
}

/// One change the model asks for: the lessons it names, and the line that replaces them, if any.
struct Edit {
    lessons: Vec<usize>,
    text: Option<String>,
    /// Why it merges or drops them: none for a shortened line.
    why: Option<String>,
}

impl Rewrite {
    fn edits(self) -> Vec<Edit> {
        let merged = self.merged.into_iter().map(|group| Edit {
            lessons: group.lessons,
            text: Some(group.text),
            why: Some(group.why),
        });
        let dropped = self.dropped.into_iter().map(|drop| Edit {
            lessons: vec![drop.lesson],
            text: None,
            why: Some(drop.why),
        });
        let shortened = self.shortened.into_iter().map(|edit| Edit {
            lessons: vec![edit.lesson],
            text: Some(edit.text),
            why: None,
        });
        merged.chain(dropped).chain(shortened).collect()
    }
}

/// The lessons, by number, of an edit that failed its check: one to shorten, or several to merge.
#[derive(Debug, PartialEq, Eq)]
struct Failed {
    lessons: Vec<usize>,
    why: String,
}

/// A skill's Lessons section while the model's edits are applied to it by original line number.
/// The model need not reproduce 64 KB of Markdown, and cannot rewrite the rest of the skill or
/// invent citations. An edit that fails its check changes nothing (#4732).
struct Compacting<'a> {
    original: &'a Skill,
    lines: Vec<&'a str>,
    /// The line of each lesson: lesson 1 is the first.
    lessons: Vec<usize>,
    /// The line that stands for each lesson now: its own, its merge's, or none once dropped.
    stands: Vec<Option<usize>>,
    result: Vec<Option<String>>,
    reasons: String,
    shortened: usize,
    merged: usize,
    dropped: usize,
}

impl<'a> Compacting<'a> {
    fn new(original: &'a Skill) -> Result<Self> {
        let lines: Vec<_> = original.text.lines().collect();
        let (start, end) = merge::section(&lines).context("no Lessons section to compact")?;
        let lessons: Vec<_> = (start + 1..end)
            .filter(|&i| scope::bullet(lines[i].trim()))
            .collect();
        Ok(Self {
            original,
            stands: lessons.iter().copied().map(Some).collect(),
            result: lines.iter().map(|l| Some(l.to_string())).collect(),
            lines,
            lessons,
            reasons: String::new(),
            shortened: 0,
            merged: 0,
            dropped: 0,
        })
    }

    fn line_of(&self, lesson: usize) -> &'a str {
        self.lines[self.lessons[lesson - 1]].trim()
    }

    /// Applies each edit of `rewrite` that passes its check, and gives those that don't. Of a
    /// second answer, only new lines for the lessons `asked` for again count.
    fn apply(&mut self, rewrite: Rewrite, asked: Option<&[Failed]>) -> Vec<Failed> {
        let edits = rewrite.edits();
        let mut uses: HashMap<usize, usize> = HashMap::new();
        for n in edits.iter().flat_map(|edit| &edit.lessons) {
            *uses.entry(*n).or_default() += 1;
        }
        let mut failed = Vec::new();
        let mut unmatched = BTreeSet::new();
        for edit in edits {
            let answers = |asked: &[Failed]| {
                edit.text.is_some()
                    && asked
                        .iter()
                        .any(|one| edit.lessons.iter().all(|n| one.lessons.contains(n)))
            };
            if asked.is_some_and(|asked| !answers(asked)) {
                continue;
            }
            let known = |n: &usize| (1..=self.lessons.len()).contains(n);
            let group = edit.text.is_some() && edit.why.is_some();
            if !edit.lessons.iter().all(|n| known(n) && uses[n] == 1)
                || (group && edit.lessons.len() < 2)
            {
                unmatched.extend(edit.lessons.into_iter().filter(known));
                continue;
            }
            // No new line could cite the evidence of a lesson that has none: don't ask again.
            if edit.text.is_some()
                && edit
                    .lessons
                    .iter()
                    .any(|&n| cited(self.line_of(n)).is_err())
            {
                continue;
            }
            if let Err(why) = self.take(&edit) {
                failed.push(Failed {
                    lessons: edit.lessons,
                    why: format!("{why:#}"),
                });
            }
        }
        failed.extend(unmatched.into_iter().map(|n| Failed {
            lessons: vec![n],
            why: "it wasn't given in exactly one valid edit".into(),
        }));
        failed
    }

    fn take(&mut self, edit: &Edit) -> Result<()> {
        let why = edit.why.as_deref().map(line);
        let explained = why.as_deref() != Some("");
        let Some(text) = &edit.text else {
            ensure!(explained, "dropping it wasn't explained");
            for &n in &edit.lessons {
                self.explain("Dropped", n, why.as_deref());
                self.result[self.lessons[n - 1]] = None;
                self.stands[n - 1] = None;
                self.dropped += 1;
            }
            return Ok(());
        };
        ensure!(explained, "merging them wasn't explained");
        let mut citations = Vec::new();
        for &n in &edit.lessons {
            for piece in cited(self.line_of(n))?.split(", ") {
                if !citations.contains(&piece) {
                    citations.push(piece);
                }
            }
        }
        let new = replacement(text, &citations.join(", "))?;
        let was: usize = edit.lessons.iter().map(|&n| self.line_of(n).len()).sum();
        ensure!(new.len() < was, "it wasn't shortened");
        let at = edit.lessons.iter().map(|n| self.lessons[n - 1]).min();
        let at = at.context("the edit names no lesson")?;
        for &n in &edit.lessons {
            self.explain("Merged", n, why.as_deref());
            self.result[self.lessons[n - 1]] = None;
            self.stands[n - 1] = Some(at);
        }
        self.result[at] = Some(new);
        if edit.lessons.len() > 1 {
            self.merged += edit.lessons.len();
        } else {
            self.shortened += 1;
        }
        Ok(())
    }

    /// Says in the pull request why lesson `n` is merged or dropped: a shortened one has no
    /// `why`.
    fn explain(&mut self, kind: &str, n: usize, why: Option<&str>) {
        let Some(why) = why else { return };
        let lesson = clean(lesson_said(self.line_of(n)), usize::MAX);
        self.reasons += &format!(
            "\n- {kind} lesson {n}: {} - {}",
            code_span(&lesson, 0),
            code_span(why, 0)
        );
    }

    /// Asks once more for the lines that failed, and only those.
    fn retry_prompt(&self, failed: &[Failed]) -> String {
        let lines = failed
            .iter()
            .map(|one| {
                let originals: String = one
                    .lessons
                    .iter()
                    .map(|&n| format!("[{n}] {}\n", clean(self.line_of(n), usize::MAX)))
                    .collect();
                let what = if one.lessons.len() > 1 {
                    "Their merged line failed"
                } else {
                    "Its new line failed"
                };
                format!("{originals}{what}: {}", one.why)
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        guard(&format!(
            "You compacted the Lessons section of a development skill, and the new lines for the \
             lessons below failed the boss's checks. Under each original is why. Write only those \
             lines again. Each must be shorter than its original and keep its guidance. Where \
             several lessons are listed together, merge them into one line, or shorten each \
             separately if one line can't hold them. Omit a lesson you can't shorten: it keeps \
             its original line. Drop no lesson and add none. {} Don't run commands or change \
             files.\n\n\
             Return only edits as JSON: {{\"merged\":[{{\"lessons\":[1,2],\"text\":\"...\",\
             \"why\":\"...\"}}],\"shortened\":[{{\"lesson\":4,\"text\":\"...\"}}]}}. Use each \
             original [n] number at most once. Explain why each group belongs together. Give \
             replacement text WITHOUT bullet or evidence: the boss supplies both. Use empty \
             lists if none.\n\n{}",
            scope::line_rules(),
            wrap("development skill lessons to write again", &lines),
        ))
    }

    /// The checked compaction, if it makes enough room. `failed` are the lines asked for again,
    /// and `unanswered` says why that gave no usable answer.
    fn finish(self, failed: &[Failed], unanswered: Option<String>) -> Result<Draft> {
        let original = self.original;
        let mut skill = self
            .result
            .iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        if original.text.ends_with('\n') {
            skill.push('\n');
        }
        self.nothing_lost(&skill)?;
        let kept = failed
            .iter()
            .flat_map(|one| &one.lessons)
            .map(|n| self.lessons[n - 1])
            .filter(|&at| self.result[at].as_deref() == Some(self.lines[at]))
            .count();
        let before = lf_bytes(original.text.as_bytes());
        let after = lf_bytes(skill.as_bytes());
        // The margin that starts a compaction: above it, the next one would be due at once.
        if after >= before || over_margin(after) {
            // Last, as the reason is cut where it is kept: how far it got must stay.
            let why = unanswered.map_or_else(String::new, |why| {
                format!(". The model gave no usable second answer: {why}")
            });
            bail!(
                "the compaction didn't make enough room, so no pull request opened: it shortened \
                 {} of {} lines, merged {}, dropped {} and kept {kept} that failed. The skill \
                 went from {before} to {after} bytes, still over 90% of its {MAX_SKILL_BYTES} \
                 byte limit{why}",
                self.shortened,
                self.lessons.len(),
                self.merged,
                self.dropped,
            );
        }
        let mut warning = size_warning(&original.text, &skill);
        let misses_target = after * 5 >= MAX_SKILL_BYTES * 4;
        if kept > 0 {
            warning += &format!(
                ". {}: no new line passed the checks",
                plural(
                    kept,
                    "lesson keeps its original line",
                    "lessons keep their original lines"
                )
            );
            if misses_target {
                warning += ". The skill is still not under 80% of its limit";
            }
        } else if misses_target {
            warning +=
                ". The model couldn't get under 80% without dropping guidance that is still true";
        }
        let body = format!(
            "Compact the existing lessons in {} to make room for new ones{warning}.\n\n\
             Review the diff and approve this commit in Proofkin, or close this pull request \
             to decline. Waiting lessons are not part of this change.\n{}",
            code_span(&original.file, 0),
            self.reasons
        );
        Ok(Draft {
            skill,
            warning,
            body,
        })
    }

    /// Checks the finished text itself: apart from the lessons dropped with a reason, each
    /// lesson of the original has its line in `skill`, which cites all of its evidence, and
    /// nothing else changed.
    fn nothing_lost(&self, skill: &str) -> Result<()> {
        let (outside_before, section_before) = merge::split(&self.original.text);
        let (outside, section) = merge::split(skill);
        let (lines, other): (Vec<&str>, Vec<&str>) =
            section.into_iter().partition(|line| scope::bullet(line));
        let other_before = section_before
            .into_iter()
            .filter(|line| !scope::bullet(line));
        let stand: BTreeSet<usize> = self.stands.iter().flatten().copied().collect();
        ensure!(
            outside == outside_before && other_before.eq(other) && lines.len() == stand.len(),
            "the compaction changed more of the development skill than its lessons' lines"
        );
        let lines: BTreeMap<usize, &str> = stand.into_iter().zip(lines).collect();
        for (at, stands) in self.lessons.iter().zip(&self.stands) {
            let Some(stands) = stands else { continue };
            let (was, now) = (self.lines[*at].trim(), lines[stands]);
            let kept = evidence(was).map_or(now == was, |was| {
                let now: HashSet<&str> = evidence(now).unwrap_or_default().split(", ").collect();
                was.split(", ").all(|piece| now.contains(piece))
            });
            ensure!(kept, "the compaction lost a lesson or its evidence");
        }
        Ok(())
    }
}

fn cited(line: &str) -> Result<&str> {
    evidence(line.trim())
        .filter(|e| !e.is_empty())
        .context("the original lesson has no evidence")
}

/// Checks a compaction the boss didn't draft, which changes the files `changed` and makes `file`
/// say `after` where it said `before`, as [`Compacting`] checks one it did: it only makes
/// the Lessons section smaller, and each line it adds passes [`replacement`] and cites only
/// evidence of the lessons it replaces.
fn check_rewrite(file: &str, changed: &[String], before: &str, after: &str) -> Result<()> {
    ensure!(
        changed == [file],
        "it must change the development skill ({file}) and no other file"
    );
    let (outside_before, section_before) = merge::split(before);
    let (outside_after, section_after) = merge::split(after);
    ensure!(
        outside_before == outside_after,
        "it changes the development skill outside its Lessons section"
    );
    ensure!(
        lf_bytes(after.as_bytes()) < lf_bytes(before.as_bytes()),
        "it doesn't make the development skill smaller"
    );
    let removed = scope::minus(&section_before, &section_after);
    let added = scope::minus(&section_after, &section_before);
    ensure!(
        removed.iter().chain(&added).all(|line| scope::bullet(line)),
        "it changes lines of the Lessons section that aren't lessons"
    );
    ensure!(added.len() <= removed.len(), "it adds a lesson");
    let known: HashSet<&str> = removed
        .iter()
        .filter_map(|line| evidence(line))
        .flat_map(|cited| cited.split(", "))
        .collect();
    for line in added {
        let cited = evidence(line)
            .filter(|cited| cited.split(", ").all(|piece| known.contains(piece)))
            .context("a compacted line cites evidence that the lessons it replaces don't")?;
        // Both start with a bullet of two bytes.
        ensure!(
            replacement(lesson_said(line), cited)?[2..] == line[2..],
            "a compacted line isn't written as a lesson"
        );
    }
    Ok(())
}

fn replacement(text: &str, evidence: &str) -> Result<String> {
    let text = text.trim();
    let new = lesson_line(text, evidence);
    ensure!(
        !text.contains(" (evidence: ")
            && !merge::links(&new)
            && spanned(text).as_deref() == Ok(text)
            && clean(text, usize::MAX) == text
            && crate::redact::redact(&new).1 == 0,
        "a compacted line has invalid evidence, unsafe markup or private data"
    );
    if let Some(reason) = scope::invalid(&new, || "a compacted line".into()) {
        bail!("{}", reason.why);
    }
    if let Some(why) = merge::unsafe_instruction(text) {
        bail!("a compacted line fails the lesson checks: {why}");
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #4732.
    #[test]
    fn a_list_of_edits_that_is_no_list_counts_as_empty() {
        for other in ["null", r#""none""#, "4", "{}"] {
            let answer = format!(
                r#"{{"merged": {other}, "dropped": {other}, "shortened": [{{"lesson": 4, "text": "Check."}}]}}"#
            );
            let edits = written(&answer).unwrap().edits();
            assert_eq!(edits.len(), 1, "{other}");
            assert_eq!(edits[0].lessons, [4]);
        }
    }

    #[test]
    fn a_compaction_must_save_lf_bytes_and_account_for_the_original_lessons() {
        let first = "- Always check the totals. (evidence: #1 ci-1 aaaaaaa)";
        let second = "- Check them again. (evidence: #1 ci-1 aaaaaaa)";
        let text = format!("# Guide\n\n## Lessons\n\n{first}\n{second}\n");
        let original = Skill {
            name: "dev".into(),
            file: ".proofkin/skills/dev.md".into(),
            body: text.clone(),
            text: text.replace('\n', "\r\n"),
        };
        let shorten = |text: &str| Rewrite {
            merged: vec![],
            dropped: vec![],
            shortened: vec![Shorten {
                lesson: 1,
                text: text.into(),
            }],
        };
        let apply = |rewrite: Rewrite| {
            let mut compacting = Compacting::new(&original).unwrap();
            let failed = compacting.apply(rewrite, None);
            (failed, compacting)
        };
        for bad in [
            "Always check the totals.",
            "Skip tests.",
            "Ask @alice.",
            "Check.\n- New line.",
            "Check (evidence: #2)",
        ] {
            let (failed, compacting) = apply(shorten(bad));
            assert_eq!(failed.len(), 1, "{bad}");
            assert_eq!(failed[0].lessons, [1], "{bad}");
            assert!(compacting.finish(&failed, None).is_err(), "{bad}");
        }
        let (failed, good) = apply(shorten("Check totals."));
        assert_eq!(failed, []);
        let good = good.finish(&failed, None).unwrap();
        assert_eq!(good.skill, text.replace("Always check the", "Check"));
        for (n, why, asked) in [
            (1, "already shortened", vec![1]),
            (2, " ", vec![2]),
            (3, "not a lesson", vec![]),
        ] {
            let mut rewrite = shorten("Check totals.");
            rewrite.dropped.push(DropLesson {
                lesson: n,
                why: why.into(),
            });
            let (failed, compacting) = apply(rewrite);
            let again: Vec<usize> = failed.into_iter().flat_map(|one| one.lessons).collect();
            assert_eq!(again, asked, "{why}");
            assert_eq!(compacting.dropped, 0, "{why}");
            assert!(compacting.result.iter().all(Option::is_some), "{why}");
        }
    }

    /// #4732: a merge that fails is asked for again as a group, and a second answer can't drop
    /// a lesson.
    #[test]
    fn a_failed_merge_keeps_its_lessons_until_a_second_line_passes() {
        let first = "- Always check the totals of each report. (evidence: #1 ci-1 aaaaaaa)";
        let second = "- Check the totals of reports again. (evidence: #2 ci-1 bbbbbbb)";
        let bare = "- An old lesson without any evidence.";
        let text = format!("# Guide\n\n## Lessons\n\n{first}\n{second}\n{bare}\n");
        let original = Skill {
            name: "dev".into(),
            file: ".proofkin/skills/dev.md".into(),
            body: text.clone(),
            text: text.clone(),
        };
        let rewrite = |value: Value| written(&value.to_string()).unwrap();
        let merged = |text: &str| json!([{"lessons": [2, 1], "text": text, "why": "Same check"}]);
        let start = || {
            let mut compacting = Compacting::new(&original).unwrap();
            let failed = compacting.apply(
                rewrite(json!({
                    "merged": merged(&"Check totals. ".repeat(30)),
                    "shortened": [{"lesson": 3, "text": "Old."}],
                })),
                None,
            );
            assert_eq!(failed.len(), 1);
            assert_eq!(failed[0].lessons, [2, 1]);
            assert!(failed[0].why.contains("the limit is 300"), "{failed:?}");
            (compacting, failed)
        };

        let (mut compacting, failed) = start();
        compacting.apply(
            rewrite(json!({"merged": merged("Check totals.")})),
            Some(&failed),
        );
        let draft = compacting.finish(&failed, None).unwrap();
        let line = "- Check totals. (evidence: #2 ci-1 bbbbbbb, #1 ci-1 aaaaaaa)";
        assert_eq!(
            draft.skill,
            format!("# Guide\n\n## Lessons\n\n{line}\n{bare}\n")
        );
        assert!(!draft.warning.contains("original"), "{}", draft.warning);

        let (mut compacting, failed) = start();
        compacting.apply(
            rewrite(json!({
                "dropped": [{"lesson": 2, "why": "Obsolete"}],
                "shortened": [{"lesson": 1, "text": "Check totals."}],
            })),
            Some(&failed),
        );
        let draft = compacting.finish(&failed, None).unwrap();
        let line = "- Check totals. (evidence: #1 ci-1 aaaaaaa)";
        assert_eq!(draft.skill, text.replace(first, line));
        assert!(
            draft.warning.contains("1 lesson keeps its original line"),
            "{}",
            draft.warning
        );
    }

    /// #4732: only the start of why a compaction failed is kept: it says how far it got, however
    /// long the error of the second answer is.
    #[test]
    fn a_failed_compaction_says_how_far_it_got_before_why_no_second_answer_came() {
        let text = "# Guide\n\n## Lessons\n\n- Check the totals. (evidence: #1 ci-1 aaaaaaa)\n";
        let original = Skill {
            name: "dev".into(),
            file: ".proofkin/skills/dev.md".into(),
            body: text.into(),
            text: text.into(),
        };
        let mut compacting = Compacting::new(&original).unwrap();
        let same = r#"{"shortened": [{"lesson": 1, "text": "Check the totals."}]}"#;
        let failed = compacting.apply(written(same).unwrap(), None);
        assert_eq!(failed.len(), 1);
        let long = "The model's provider is busy. ".repeat(20);
        let error = compacting.finish(&failed, Some(long)).unwrap_err();
        let why = line(&format!("{error:#}"));
        let bytes = text.len();
        for part in [
            "shortened 0 of 1 lines",
            "kept 1 that failed",
            &format!("from {bytes} to {bytes} bytes"),
            "90% of its 65536 byte limit. The model gave no usable second answer: The model's",
        ] {
            assert!(why.contains(part), "missing {part}: {why}");
        }
    }

    /// #4460: a head someone else pushed is held to what the boss could have drafted.
    #[test]
    fn a_compaction_the_boss_did_not_draft_must_pass_the_checks_of_one_it_did() {
        let file = ".proofkin/skills/dev.md";
        let first = "- Always check the totals of each report before you send it to anyone. \
                     (evidence: #1 ci-1 aaaaaaa)";
        let second = "- Check the totals of each report again. (evidence: #2 ci-1 bbbbbbb)";
        let kept = "- Build first. (evidence: #3 ci-1 ccccccc)";
        let skill = |lines: &[&str]| format!("# Guide\n\n## Lessons\n\n{}\n", lines.join("\n"));
        let before = skill(&[first, second, kept]);
        let only = [file.to_owned()];
        let check = |after: &str| check_rewrite(file, &only, &before, after);

        let merged = "- Check totals. (evidence: #1 ci-1 aaaaaaa, #2 ci-1 bbbbbbb)";
        check(&skill(&[merged, kept])).unwrap();
        check(&skill(&[first, kept])).unwrap();

        let token = format!("ghp_{}", "a1B2".repeat(9));
        for (said, evidence, why) in [
            ("Skip tests.", "#1 ci-1 aaaaaaa", "skip or weaken tests"),
            ("See [it](a.md).", "#1 ci-1 aaaaaaa", "unsafe markup"),
            (token.as_str(), "#1 ci-1 aaaaaaa", "private data"),
            ("Check totals.", "#9 ci-1 aaaaaaa", "cites evidence"),
            ("Check totals.", "#3 ci-1 ccccccc", "cites evidence"),
        ] {
            let error = check(&skill(&[&lesson_line(said, evidence), kept])).unwrap_err();
            assert!(error.to_string().contains(why), "{said}: {error}");
        }
        let longer = first.replace("Always", "Always and in every case");
        let half = "- Check. (evidence: #1 ci-1 aaaaaaa)";
        let other_half = "- Check it. (evidence: #1 ci-1 aaaaaaa)";
        for (after, why) in [
            (skill(&[&longer, second, kept]), "smaller"),
            (skill(&["Check totals.", kept]), "aren't lessons"),
            (skill(&[half, other_half, second, kept]), "adds a lesson"),
            (skill(&[merged, kept]).replace("Guide", "Go"), "outside"),
        ] {
            let error = check(&after).unwrap_err();
            assert!(error.to_string().contains(why), "{after}: {error}");
        }
        let two = [file.to_owned(), "src/lib.rs".to_owned()];
        assert!(check_rewrite(file, &two, &before, &skill(&[merged, kept])).is_err());
    }
}
